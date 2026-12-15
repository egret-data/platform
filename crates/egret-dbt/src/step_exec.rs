//! R1.5 PR 1: what runs the pipeline steps that are not dbt.
//!
//! A step type that is not `dbt.*`, `wait_asset` or `notify` is run by a [`StepExecutor`] that
//! `engine_step` finds in a [`StepRegistry`]. The registry is empty in this PR: every non-dbt
//! type is declared (so the OpenAPI contract and the editor can rely on the names) and refused
//! with `kind_not_supported` until a later PR registers its executor and flips [`available`].
//!
//! An executor runs as the environment's run-as principal, never as the author of the file, and
//! its [`StepOutput`] is kept small: `outputs` is at most [`MAX_OUTPUT_BYTES`] and holds no
//! rows and no response body.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use egret_dbt_api::{DbtStepKind, DbtStepType};
use serde_json::Value;
use uuid::Uuid;

/// The permission to look at objects in a storage connection.
pub const STORAGE_READ: &str = "storage:read";

/// A step's `outputs` JSON is at most this long once serialised.
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Whether this build has an executor for `t`. `true` for every type the JobRunner or the
/// engine already ran before R1.5; the new types turn `true` one by one.
pub fn available(t: DbtStepType) -> bool {
    !t.is_engine_kind()
        || matches!(
            t,
            DbtStepType::HttpRequest
                | DbtStepType::WaitTime
                | DbtStepType::SqlQuery
                | DbtStepType::WaitSql
                | DbtStepType::WaitHttp
                | DbtStepType::WaitObject
                | DbtStepType::ScriptContainer
        )
}

/// What `t` needs besides a build that runs it. Names are the ones `GET .../step-types` lists.
pub fn requires(t: DbtStepType) -> Vec<String> {
    let r: &[&str] = match t {
        DbtStepType::SqlQuery | DbtStepType::WaitSql => &["engine_runtime", "connection_access"],
        DbtStepType::WaitObject => &["engine_runtime", "storage_access"],
        DbtStepType::HttpRequest | DbtStepType::WaitHttp | DbtStepType::WaitTime => {
            &["engine_runtime"]
        }
        DbtStepType::ScriptContainer => {
            &["engine_runtime", "workflow_containers", "pipeline:script"]
        }
        DbtStepType::DbtRunOperation => &[crate::DBT_PIPELINE_RUN_OPERATION],
        _ => &[],
    };
    r.iter().map(|s| s.to_string()).collect()
}

/// Reads a workspace secret by name for a step that calls `secret('NAME')`. Never global: a name
/// is looked up in the run's workspace only.
#[async_trait]
pub trait StepSecrets: Send + Sync {
    /// The secret's value (its `value` key), or `None` when there is none or it cannot be read.
    async fn value(&self, workspace: Uuid, name: &str) -> Option<String>;
}

#[async_trait]
impl StepSecrets for egret_secrets::WorkspaceSecretStore {
    async fn value(&self, workspace: Uuid, name: &str) -> Option<String> {
        self.resolve_typed_by_name(workspace, name)
            .await
            .ok()
            .and_then(|t| t.data.get("value").cloned())
    }
}

/// Whether the people and the account behind a run may still do what a step is about to do.
/// The file was checked when it was validated or released, against whoever did that; the answer
/// can go stale (a role taken back, a person who left), so a step asks again right before it
/// resolves a secret.
#[async_trait]
pub trait StepAccess: Send + Sync {
    /// `true` only when every one of these holds `workflow:use_secrets` in the run's workspace
    /// now: the person who made the run's release, the person who requested the deployment that
    /// put it in the environment (when there is one), and the run-as service account. Any doubt
    /// (a person who is gone, no such account, a lookup error) is `false`.
    async fn may_use_secrets(&self, ctx: &StepCtx) -> bool;

    /// `true` only when the run-as service account holds `storage:read` in the run's workspace
    /// now. Any doubt (no such account in this workspace, a lookup error) is `false`.
    async fn may_read_storage(&self, _ctx: &StepCtx) -> bool {
        false
    }
}

/// [`StepAccess`] decided by the policy engine.
pub struct PdpStepAccess {
    pub pdp: Arc<dyn egret_core::authz::Pdp>,
    pub db: egret_metastore::Db,
}

impl PdpStepAccess {
    /// Whether `user` holds `action` in `workspace` right now.
    async fn user_may(
        &self,
        resource: egret_core::authz::Resource,
        user: Uuid,
        action: &str,
    ) -> bool {
        let Ok(groups) =
            sqlx::query_scalar::<_, Uuid>("SELECT group_id FROM user_groups WHERE user_id = $1")
                .bind(user)
                .fetch_all(&self.db.pool)
                .await
        else {
            return false;
        };
        let subject = egret_core::authz::Subject {
            user_id: egret_core::ids::UserId(user),
            group_ids: groups.into_iter().map(egret_core::ids::GroupId).collect(),
            impersonator: None,
        };
        matches!(
            self.pdp
                .authorize(&subject, action, &resource)
                .await,
            Ok(d) if d.allow
        )
    }
}

#[async_trait]
impl StepAccess for PdpStepAccess {
    async fn may_read_storage(&self, ctx: &StepCtx) -> bool {
        // The run-as account of THIS workspace, and nobody else: a name that is another
        // workspace's account, or none, is a refusal.
        let Ok(Some(account)) = sqlx::query_scalar::<_, Uuid>(
            "SELECT user_id FROM service_accounts \
             WHERE scope = 'workspace' AND workspace_id = $1 AND name = $2",
        )
        .bind(ctx.workspace)
        .bind(&ctx.principal)
        .fetch_optional(&self.db.pool)
        .await
        else {
            return false;
        };
        // Like the storage API: `storage:read` is a platform permission, asked on the platform.
        self.user_may(egret_core::authz::Resource::Platform, account, STORAGE_READ)
            .await
    }

    async fn may_use_secrets(&self, ctx: &StepCtx) -> bool {
        // The run-as account is looked up in THIS workspace only: the name of another
        // workspace's account, or none at all, is a refusal.
        let Ok(Some(account)) = sqlx::query_scalar::<_, Uuid>(
            "SELECT user_id FROM service_accounts \
             WHERE scope = 'workspace' AND workspace_id = $1 AND name = $2",
        )
        .bind(ctx.workspace)
        .bind(&ctx.principal)
        .fetch_optional(&self.db.pool)
        .await
        else {
            return false;
        };
        let mut who = vec![account];
        if let Some(release) = ctx.release {
            // Whoever made the release, and whoever asked for it to go live in this environment.
            // A NULL is a person who has since been deleted: nobody to vouch for the file.
            let Ok(rows) = sqlx::query_as::<_, (Option<Uuid>, Option<Uuid>, Option<Uuid>)>(
                "SELECT r.created_by, d.id, d.requested_by \
                 FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id \
                 LEFT JOIN dbt.deployments d ON d.release_id = r.id AND d.environment_id = $3 \
                      AND d.status = 'active' \
                 WHERE r.id = $1 AND p.workspace_id = $2",
            )
            .bind(release)
            .bind(ctx.workspace)
            .bind(ctx.environment)
            .fetch_all(&self.db.pool)
            .await
            else {
                return false;
            };
            if rows.is_empty() {
                return false;
            }
            for (created_by, deployment, requested_by) in rows {
                let Some(created_by) = created_by else {
                    return false;
                };
                who.push(created_by);
                // A release that no deployment put here (the LEFT JOIN found none) has no
                // promoter to ask; a deployment whose requester is gone is a refusal.
                if deployment.is_some() {
                    let Some(requested_by) = requested_by else {
                        return false;
                    };
                    who.push(requested_by);
                }
            }
        }
        for user in who {
            if !self
                .user_may(
                    egret_core::authz::Resource::Workspace(egret_core::ids::WorkspaceId(
                        ctx.workspace,
                    )),
                    user,
                    crate::step_issues::USE_SECRETS,
                )
                .await
            {
                return false;
            }
        }
        true
    }
}

/// What one step attempt gets to work with.
#[derive(Debug, Clone)]
pub struct StepCtx {
    pub workspace: Uuid,
    pub environment: Uuid,
    /// The release the run executes, when it has one (a pipeline run does).
    pub release: Option<Uuid>,
    pub run: Uuid,
    pub step_id: String,
    pub attempt: i32,
    /// The environment's run-as principal (`svc:` prefix, checked by the caller).
    pub principal: String,
    pub params: Value,
    /// The step's own budget (`params.timeout_s`, capped by the operator).
    pub timeout: Duration,
}

/// How one attempt ended.
#[derive(Debug, Clone)]
pub enum StepOutput {
    Success(Value),
    /// The step failed; the reason is one line and holds neither SQL, URL query nor secret.
    Failed(String),
    TimedOut,
    /// A sensor's own timeout, with what it saw while waiting (for `soft_fail` outputs).
    TimedOutWith {
        polls: u64,
        waited_s: u64,
    },
    Cancelled,
}

impl PartialEq for StepOutput {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Success(a), Self::Success(b)) => a == b,
            (Self::Failed(a), Self::Failed(b)) => a == b,
            (Self::TimedOut, Self::TimedOut)
            | (Self::TimedOut, Self::TimedOutWith { .. })
            | (Self::TimedOutWith { .. }, Self::TimedOut) => true,
            (
                Self::TimedOutWith {
                    polls: a,
                    waited_s: b,
                },
                Self::TimedOutWith {
                    polls: c,
                    waited_s: d,
                },
            ) => a == c && b == d,
            (Self::Cancelled, Self::Cancelled) => true,
            _ => false,
        }
    }
}

#[async_trait]
pub trait StepExecutor: Send + Sync {
    fn kind(&self) -> DbtStepKind;
    fn supports(&self, t: DbtStepType) -> bool;
    /// Runs one attempt. It must return when `ctx.timeout` passes and must stop when the future
    /// is dropped (that is how a cancel reaches it).
    async fn run(&self, ctx: &StepCtx) -> StepOutput;
}

/// The executors a runner has, by the types they support.
#[derive(Default, Clone)]
pub struct StepRegistry {
    execs: Vec<Arc<dyn StepExecutor>>,
}

impl StepRegistry {
    /// Adds the `script.container` executor, which runs on `port` (the Workflows engine's
    /// container runner) and reads `secret()` calls of its `env` from `secrets`.
    pub fn with_script(
        mut self,
        port: Arc<dyn egret_dbt_api::ports::ScriptRunPort>,
        secrets: Arc<dyn StepSecrets>,
    ) -> Self {
        self.register(Arc::new(crate::step_script::ScriptContainerStep {
            port,
            secrets,
        }));
        self
    }

    pub fn register(&mut self, e: Arc<dyn StepExecutor>) {
        self.execs.push(e);
    }

    pub fn find(&self, t: DbtStepType) -> Option<Arc<dyn StepExecutor>> {
        self.execs.iter().find(|e| e.supports(t)).cloned()
    }

    /// The types that have an executor here, for tests and diagnostics.
    pub fn types(&self) -> HashMap<&'static str, DbtStepKind> {
        DbtStepType::ALL
            .iter()
            .filter(|t| self.find(**t).is_some())
            .map(|t| (t.as_str(), t.kind()))
            .collect()
    }
}

impl StepRegistry {
    /// The executors this build ships: `wait.time`, `http.request` and `wait.http`.
    pub fn standard(
        policy: egret_egress::SsrfPolicy,
        resolver: Arc<dyn egret_egress::Resolver>,
        secrets: Arc<dyn StepSecrets>,
        access: Arc<dyn StepAccess>,
    ) -> Self {
        let mut r = Self::default();
        r.register(Arc::new(crate::step_wait::WaitTimeStep));
        r.register(Arc::new(crate::pipeline_wait::WaitHttpStep {
            policy: policy.clone(),
            resolver: resolver.clone(),
            secrets: secrets.clone(),
        }));
        r.register(Arc::new(crate::step_http::HttpRequestStep {
            policy,
            resolver,
            secrets,
            access,
        }));
        r
    }
}

/// Keeps `outputs` under [`MAX_OUTPUT_BYTES`]: an oversized map is replaced by a marker, never
/// cut in the middle.
pub fn bounded(outputs: Value) -> Value {
    match serde_json::to_vec(&outputs) {
        Ok(b) if b.len() <= MAX_OUTPUT_BYTES => outputs,
        _ => serde_json::json!({"truncated": true}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;
    #[async_trait]
    impl StepExecutor for Fake {
        fn kind(&self) -> DbtStepKind {
            DbtStepKind::Http
        }
        fn supports(&self, t: DbtStepType) -> bool {
            t == DbtStepType::HttpRequest
        }
        async fn run(&self, _: &StepCtx) -> StepOutput {
            StepOutput::Success(serde_json::json!({"code": 200}))
        }
    }

    #[test]
    fn an_empty_registry_runs_no_engine_kind() {
        let r = StepRegistry::default();
        for t in DbtStepType::ALL {
            assert!(r.find(t).is_none(), "{t:?}");
        }
        assert!(r.types().is_empty());
    }

    #[test]
    fn a_registered_executor_is_found_by_the_types_it_supports_only() {
        let mut r = StepRegistry::default();
        r.register(Arc::new(Fake));
        assert!(r.find(DbtStepType::HttpRequest).is_some());
        assert!(r.find(DbtStepType::WaitTime).is_none());
        assert_eq!(r.types().len(), 1);
    }

    #[test]
    fn only_the_engine_kinds_are_unavailable_and_each_names_what_it_requires() {
        for t in DbtStepType::ALL {
            let runs = matches!(
                t,
                DbtStepType::HttpRequest
                    | DbtStepType::WaitTime
                    | DbtStepType::SqlQuery
                    | DbtStepType::WaitSql
                    | DbtStepType::WaitHttp
                    | DbtStepType::WaitObject
                    | DbtStepType::ScriptContainer
            );
            assert_eq!(available(t), !t.is_engine_kind() || runs, "{t:?}");
            assert_eq!(
                requires(t).first().map(String::as_str) == Some("engine_runtime"),
                t.is_engine_kind(),
                "{t:?}"
            );
        }
        assert!(requires(DbtStepType::ScriptContainer).contains(&"pipeline:script".to_string()));
        assert!(requires(DbtStepType::SqlQuery).contains(&"connection_access".to_string()));
        assert_eq!(
            requires(DbtStepType::WaitObject),
            ["engine_runtime", "storage_access"]
        );
    }

    #[test]
    fn outputs_over_the_cap_are_replaced_not_cut() {
        let big = serde_json::json!({"x": "a".repeat(MAX_OUTPUT_BYTES)});
        assert_eq!(bounded(big), serde_json::json!({"truncated": true}));
        let ok = serde_json::json!({"code": 200});
        assert_eq!(bounded(ok.clone()), ok);
    }
}
