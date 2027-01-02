#![allow(dead_code)]
//! Shared fixture: real database, REAL Cedar PDP, real `WsContext`, production CSRF layer.
//!
//! (original authz header follows)
//! `/api/ws/{workspace}/dbt…` from the caller's side while every handler is a 501 stub:
//! real database, REAL Cedar PDP, real `WsContext` (sessions, membership, feature switch) and
//! the production CSRF layer. What is proved here is the contract that outlives the stubs:
//! who may call a route (`dbt:read` / `dbt:develop` / `dbt:manage`), that the `dbt` feature is
//! off by default, and that the router and the OpenAPI document declare the same routes.

pub mod delivery;
pub mod delivery_worker;
pub mod git_repo;
pub mod planning_links;
pub mod pod;
pub mod rig;
pub mod scale;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_core::{UserId, WorkspaceId};
use egret_dbt::{dbt_router, DbtState};
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
use egret_workspace::rbac::Authorizer;
use egret_workspace::workspaces::WorkspaceRepo;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

/// DNS stand-in: every known name resolves to loopback (so a probe of an operator-allowed name
/// reaches nothing real); the policy decides which of them may be dialled.
pub struct FakeResolver;

/// Branch probe stand-in: `no-such-branch` is not on the remote, `unreachable` cannot be asked,
/// every other branch exists.
pub struct FakeBranches;

#[async_trait::async_trait]
impl egret_dbt::BranchProbe for FakeBranches {
    async fn exists(
        &self,
        _url: &str,
        branch: &str,
        _cred: Option<&egret_dbt::GitCredential>,
        _policy: &egret_egress::SsrfPolicy,
        _resolver: &dyn egret_egress::Resolver,
    ) -> Result<bool, String> {
        match branch {
            "no-such-branch" => Ok(false),
            "unreachable" => Err("cannot reach the remote".into()),
            _ => Ok(true),
        }
    }

    async fn tip(
        &self,
        _url: &str,
        branch: &str,
        _cred: Option<&egret_dbt::GitCredential>,
        _policy: &egret_egress::SsrfPolicy,
        _resolver: &dyn egret_egress::Resolver,
    ) -> Result<Option<String>, String> {
        match branch {
            "no-such-branch" => Ok(None),
            "unreachable" => Err("cannot reach the remote".into()),
            _ => Ok(Some("a".repeat(40))),
        }
    }
}

/// Subdirectory probe stand-in: `nope/...` is not on the branch, `unreachable/...` cannot be
/// asked, every other subdirectory exists.
pub struct FakeSubdirectories;

#[async_trait::async_trait]
impl egret_dbt::SubdirectoryProbe for FakeSubdirectories {
    async fn exists(
        &self,
        _url: &str,
        branch: &str,
        subdirectory: &str,
        _cred: Option<&egret_dbt::GitCredential>,
        _policy: &egret_egress::SsrfPolicy,
        _resolver: &dyn egret_egress::Resolver,
    ) -> Result<bool, String> {
        if branch == "unreachable" || subdirectory.starts_with("unreachable") {
            return Err("cannot reach the remote".into());
        }
        Ok(!subdirectory.starts_with("nope"))
    }
}

static AUTHORS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::OnceLock::new();

static PIPELINES: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, Vec<egret_dbt::PipelineFile>>>,
> = std::sync::OnceLock::new();

/// The `pipelines/*.yml` files `FakeCommits` reports at `sha`, as `(file name, text)`; the blob id
/// is made from the text.
pub fn set_pipelines(sha: &str, files: &[(&str, &str)]) {
    use sha2::Digest;
    let v = files
        .iter()
        .map(|(n, t)| egret_dbt::PipelineFile {
            path: format!("pipelines/{n}"),
            blob_sha: format!("{:x}", sha2::Sha256::digest(t.as_bytes()))[..40].to_string(),
            text: Some(t.to_string()),
        })
        .collect();
    PIPELINES
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(sha.into(), v);
}

/// The author e-mail `FakeCommits` reports for `sha` (default `author@example.test`).
pub fn set_author(sha: &str, email: &str) {
    AUTHORS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(sha.into(), email.into());
}

/// Commit inspector stand-in: a sha of all `e` or all `f` is not on the default branch (as a real
/// single-branch clone reports both), all `d` cannot be read; every other sha is a commit `fix: thing (#7)` after a
/// commit `chore: earlier (#12)`.
pub struct FakeCommits;

#[async_trait::async_trait]
impl egret_dbt::CommitInspector for FakeCommits {
    async fn inspect(
        &self,
        _url: &str,
        _branch: &str,
        _cred: Option<&egret_dbt::GitCredential>,
        sha: &str,
        _since: Option<&str>,
        _policy: &egret_egress::SsrfPolicy,
        _resolver: &dyn egret_egress::Resolver,
    ) -> Result<egret_dbt::CommitReport, egret_dbt::InspectError> {
        let all = |c: char| sha.chars().all(|x| x == c);
        if all('e') {
            return Err(egret_dbt::InspectError::NotOnDefaultBranch);
        }
        // A single-branch clone cannot tell "not on the branch" from "not in the repository".
        if all('f') {
            return Err(egret_dbt::InspectError::NotOnDefaultBranch);
        }
        if all('d') {
            return Err(egret_dbt::InspectError::Failed("boom".into()));
        }
        let email = AUTHORS
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .get(sha)
            .cloned()
            .unwrap_or_else(|| "author@example.test".into());
        let at = chrono::Utc::now();
        let head = egret_dbt::CommitMeta {
            sha: sha.into(),
            author_email: Some(email),
            author_name: Some("An Author".into()),
            subject: "fix: thing (#7)".into(),
            committed_at: at,
        };
        let earlier = egret_dbt::CommitMeta {
            sha: "1".repeat(40),
            author_email: None,
            author_name: None,
            subject: "chore: earlier (#12)".into(),
            committed_at: at,
        };
        let pipelines = PIPELINES
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .get(sha)
            .cloned()
            .unwrap_or_default();
        Ok(egret_dbt::CommitReport {
            log: vec![head.clone(), earlier],
            head,
            pipelines,
            history: egret_dbt::delivery::graph::History::Unreadable,
        })
    }
}

#[async_trait::async_trait]
impl egret_egress::Resolver for FakeResolver {
    async fn resolve(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Vec<std::net::SocketAddr>, std::io::Error> {
        let ip: std::net::IpAddr = match host {
            "git.example.test" | "other.example.test" => [127, 0, 0, 1].into(),
            "internal.example.test" => [10, 0, 0, 5].into(),
            _ => return Err(std::io::Error::other("no such host")),
        };
        Ok(vec![std::net::SocketAddr::new(ip, port)])
    }
}

/// Test-only roles: `dbt_manager_only` has `dbt:manage` but no bind right;
/// `dbt_secret_manager` has `dbt:manage` and the Platform `secret:read` (the fallback);
/// `dbt_secret_user` has `dbt:manage` and the workspace `secret:use`;
/// `dbt_bind_only` has the bind right (`secret:use`) but not `dbt:manage`.
///
/// The P3 permissions, each with two probe roles: `dbt_only_<p>` = `dbt:read` + `<p>` and
/// `dbt_noread_<p>` = `<p>` alone (every deploy permission implies `dbt:read`).
pub const DEPLOY_PERMS: [&str; 15] = [
    "dbt:environment:read",
    "dbt:environment:manage",
    "dbt:environment:set_run_as",
    "dbt:job:read",
    "dbt:job:manage",
    "dbt:job:run",
    "dbt:run:read",
    "dbt:release:read",
    "dbt:release:create",
    "dbt:deploy",
    "dbt:policy:manage",
    "dbt:cr:read",
    "dbt:cr:create",
    "dbt:ci:run",
    "dbt:ci:preview",
];

pub fn only_role(perm: &str) -> String {
    format!("dbt_only_{}", perm.replace(':', "_"))
}

pub fn noread_role(perm: &str) -> String {
    format!("dbt_noread_{}", perm.replace(':', "_"))
}

async fn seed_roles(db: &Db) {
    let mut roles: Vec<(String, Vec<&str>)> = vec![
        ("dbt_manager_only".into(), vec!["dbt:read", "dbt:manage"]),
        (
            "dbt_secret_manager".into(),
            vec!["dbt:read", "dbt:manage", "secret:read"],
        ),
        (
            "dbt_secret_user".into(),
            vec!["dbt:read", "dbt:manage", "secret:use"],
        ),
        ("dbt_bind_only".into(), vec!["dbt:read", "secret:use"]),
        // P4.2: opens and edits change requests; the second may also manage every one.
        (
            "dbt_cr_author".into(),
            vec!["dbt:read", "dbt:cr:read", "dbt:cr:create"],
        ),
        (
            "dbt_cr_manager".into(),
            vec!["dbt:read", "dbt:manage", "dbt:cr:read", "dbt:cr:create"],
        ),
        // PR 22 (designs): each holds exactly what its name says.
        ("dbt_d_reader".into(), vec!["dbt:read", "dbt:design:read"]),
        (
            "dbt_d_writer".into(),
            vec!["dbt:read", "dbt:design:read", "dbt:design:write"],
        ),
        (
            "dbt_d_owner".into(),
            vec![
                "dbt:read",
                "dbt:design:read",
                "dbt:design:write",
                "dbt:design:approve",
            ],
        ),
        (
            "dbt_d_reviewer".into(),
            vec!["dbt:read", "dbt:review", "dbt:design:read"],
        ),
        ("dbt_d_none".into(), vec!["dbt:read"]),
        (
            "dbt_cr_manage_only".into(),
            vec!["dbt:read", "dbt:manage", "dbt:cr:read"],
        ),
        (
            "dbt_d_noread".into(),
            vec!["dbt:design:read", "dbt:design:write", "dbt:design:approve"],
        ),
        (
            "dbt_d_blind".into(),
            vec!["dbt:read", "dbt:cr:read", "dbt:cr:create"],
        ),
        // Slice A10 (planning): read, write, and write without `dbt:cr:read`.
        ("dbt_plan_reader".into(), vec!["dbt:read", "dbt:plan:read"]),
        (
            "dbt_plan_reader_cr".into(),
            vec!["dbt:read", "dbt:plan:read", "dbt:cr:read"],
        ),
        (
            "dbt_plan_writer".into(),
            vec!["dbt:read", "dbt:plan:read", "dbt:plan:write", "dbt:cr:read"],
        ),
        (
            "dbt_plan_writer_nocr".into(),
            vec!["dbt:read", "dbt:plan:read", "dbt:plan:write"],
        ),
    ];
    // R1.5 PR3: may validate a pipeline file, with and without the right to run queries.
    roles.push(("dbt_dev_noquery".into(), vec!["dbt:read", "dbt:develop"]));
    roles.push((
        "dbt_dev_query".into(),
        vec!["dbt:read", "dbt:develop", "query:run"],
    ));
    // PR 7 (legacy flow report and export): each half of the pair alone.
    roles.push(("dbt_dev_only".into(), vec!["dbt:read", "dbt:develop"]));
    roles.push(("dbt_wf_only".into(), vec!["dbt:read", "workflow:read"]));
    roles.push((
        "dbt_dev_and_wf".into(),
        vec!["dbt:read", "dbt:develop", "workflow:read"],
    ));
    for p in DEPLOY_PERMS {
        roles.push((only_role(p), vec!["dbt:read", p]));
        roles.push((noread_role(p), vec![p]));
    }
    // G2: publishes external assets (`dbt_only_dbt_asset_publish`), with and without `dbt:read`;
    // not in DEPLOY_PERMS, whose tests probe the deploy routes.
    roles.push((
        only_role("dbt:asset:publish"),
        vec!["dbt:read", "dbt:asset:publish"],
    ));
    roles.push((noread_role("dbt:asset:publish"), vec!["dbt:asset:publish"]));
    // A manager who may also change run-as, to prove the right is separate from `manage`.
    roles.push((
        "dbt_env_manager_and_run_as".into(),
        vec![
            "dbt:read",
            "dbt:environment:read",
            "dbt:environment:manage",
            "dbt:environment:set_run_as",
        ],
    ));
    // P4.1: someone who deploys but does not manage the policy, and the reverse.
    roles.push((
        "dbt_deployer".into(),
        vec!["dbt:read", "dbt:release:read", "dbt:deploy"],
    ));
    // Reads releases and deployments, changes nothing.
    roles.push((
        "dbt_release_reader".into(),
        vec!["dbt:read", "dbt:release:read"],
    ));
    roles.push((
        "dbt_policy_manager".into(),
        vec!["dbt:read", "dbt:release:read", "dbt:policy:manage"],
    ));
    // P4.4: plans backfills and may run jobs, but does not manage pipelines.
    roles.push((
        "dbt_backfiller".into(),
        vec!["dbt:read", "pipeline:backfill", "dbt:job:run"],
    ));
    // Backfill without Run: planning and creating must both refuse it.
    roles.push((
        "dbt_backfill_no_run".into(),
        vec!["dbt:read", "pipeline:backfill"],
    ));
    // A10 T7: creates branches from issues, and the same without one of the rights.
    for (name, without) in [
        ("dbt_brancher", ""),
        ("dbt_brancher_nowrite", "dbt:plan:write"),
        ("dbt_brancher_nocr", "dbt:cr:read"),
    ] {
        let all = [
            "dbt:read",
            "dbt:develop",
            "dbt:plan:read",
            "dbt:plan:write",
            "dbt:cr:read",
        ];
        roles.push((
            name.into(),
            all.into_iter().filter(|p| *p != without).collect(),
        ));
    }
    // A10 T9: may list the issues of a deployment and nothing about pull requests.
    // The two rights of the issues of a deployment, without `dbt:read`.
    roles.push((
        "dbt_issue_noread".into(),
        vec!["dbt:plan:read", "dbt:release:read"],
    ));
    roles.push((
        "dbt_issue_viewer".into(),
        vec!["dbt:read", "dbt:plan:read", "dbt:release:read"],
    ));
    // May create releases but holds no `pipeline:*` permission (G8 QA A5).
    roles.push((
        "dbt_release_no_pipeline".into(),
        vec!["dbt:read", "dbt:release:create"],
    ));
    // A run-as service account, or the person who made a release, that may call `secret()` in a
    // pipeline step.
    roles.push(("dbt_runas_secrets".into(), vec!["workflow:use_secrets"]));
    roles.push(("dbt_only_read".into(), vec!["dbt:read"]));
    // Manages the policy and reads no pull request.
    roles.push((
        "dbt_policy_only".into(),
        vec!["dbt:read", "dbt:policy:manage"],
    ));
    // The permission a test denies on one object (the PDP learns roles when it is built).
    roles.push(("dbt_deny_wf_read".into(), vec!["workflow:read"]));
    for (name, perms) in roles.iter().map(|(n, p)| (n.as_str(), p.as_slice())) {
        sqlx::query(
            "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 'dbt test role') \
             ON CONFLICT DO NOTHING",
        )
        .bind(name)
        .execute(&db.pool)
        .await
        .expect("role");
        for p in perms {
            sqlx::query(
                "INSERT INTO role_permissions (role_id, permission) \
                 SELECT id, $2 FROM roles WHERE scope = 'workspace' AND name = $1 \
                 ON CONFLICT DO NOTHING",
            )
            .bind(name)
            .bind(*p)
            .execute(&db.pool)
            .await
            .expect("role perm");
        }
    }
}

/// A policy engine that errors on one action and delegates everything else.
struct FailingOn {
    action: &'static str,
    inner: Arc<dyn egret_core::authz::Pdp>,
}

#[async_trait::async_trait]
impl egret_core::authz::Pdp for FailingOn {
    async fn authorize(
        &self,
        subject: &egret_core::authz::Subject,
        action: &str,
        resource: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        if action == self.action {
            return Err(egret_core::Error::Internal(anyhow::anyhow!(
                "policy engine unavailable"
            )));
        }
        self.inner.authorize(subject, action, resource).await
    }
}

pub struct User {
    pub token: String,
    pub id: Uuid,
    pub email: String,
}

pub struct Fixture {
    pub db: Db,
    pub router: axum::Router,
    pub owner: UserId,
    pub ws: WorkspaceId,
    pub slug: String,
    pub audit: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>>,
    pub secrets: egret_secrets::WorkspaceSecretStore,
    pub studio: Option<Arc<egret_dbt::SessionManager>>,
    /// The state the routes run on (for the reconcile pass).
    pub state: DbtState,
    pdp: Arc<dyn egret_core::authz::Pdp>,
    audit_tx: egret_audit::AuditSink,
}

/// Mounted as production mounts it: under `/api`, behind the CSRF layer.
fn router_of(st: &DbtState) -> axum::Router {
    axum::Router::new()
        .nest("/api", dbt_router())
        .layer(axum::middleware::from_fn(egret_auth::csrf::csrf_layer))
        .with_state(st.clone())
        // The webhook is anonymous and outside the CSRF layer, as in egret-server.
        .merge(
            axum::Router::new()
                .nest("/api", egret_dbt::dbt_webhook_router())
                .with_state(st.clone()),
        )
}

/// Every notification a mounted runner sent: `(workspace, to, status, name, message)`. An address
/// containing `broken` fails to send, as an SMTP server that is down would.
#[allow(dead_code)]
pub static MAIL: std::sync::Mutex<Vec<Mail>> = std::sync::Mutex::new(Vec::new());

/// `(workspace, to, status, name, message)`.
pub type Mail = (Uuid, String, String, String, Option<String>);

/// Every Slack or webhook notification a mounted runner sent:
/// `(workspace, debug of the destination, destination_key, status, step, had a signing key)`.
#[allow(dead_code)]
pub static STEP_SENT: std::sync::Mutex<Vec<StepSent>> = std::sync::Mutex::new(Vec::new());
pub type StepSent = (Uuid, String, String, String, Option<String>, bool);

/// Workspaces whose runs may not use secrets (`StepAccess` says no).
#[allow(dead_code)]
pub static SECRETS_DENIED: std::sync::Mutex<Vec<Uuid>> = std::sync::Mutex::new(Vec::new());
/// How many times a notify step read a secret value, per workspace.
#[allow(dead_code)]
pub static SECRET_READS: std::sync::Mutex<Vec<Uuid>> = std::sync::Mutex::new(Vec::new());

struct FakeNotifyAccess;

#[async_trait::async_trait]
impl egret_dbt::step_exec::StepAccess for FakeNotifyAccess {
    async fn may_use_secrets(&self, ctx: &egret_dbt::step_exec::StepCtx) -> bool {
        !SECRETS_DENIED.lock().unwrap().contains(&ctx.workspace)
    }
}

/// A secret named `missing…` has no value, one named `empty…` an empty one; any other is `s3cr3t`.
struct FakeNotifySecrets;

#[async_trait::async_trait]
impl egret_dbt::step_exec::StepSecrets for FakeNotifySecrets {
    async fn value(&self, workspace: Uuid, name: &str) -> Option<String> {
        SECRET_READS.lock().unwrap().push(workspace);
        if name.starts_with("missing") {
            None
        } else if name.starts_with("empty") {
            Some(String::new())
        } else {
            Some("s3cr3t".into())
        }
    }
}

struct MailRecorder;

#[async_trait::async_trait]
impl egret_dbt::RunNotifier for MailRecorder {
    async fn send(
        &self,
        workspace: Uuid,
        target: &egret_dbt_api::DbtNotifyTarget,
        notice: &egret_dbt::RunNotice,
    ) -> Result<(), String> {
        MAIL.lock().unwrap().push((
            workspace,
            target.target.clone(),
            notice.status.clone(),
            notice.job_name.clone(),
            notice.message.clone(),
        ));
        if target.target.contains("broken") {
            // What a real SMTP server says: it names the address. None of it may reach a log.
            return Err(format!("550 mailbox unavailable for {}", target.target));
        }
        Ok(())
    }

    async fn send_step(
        &self,
        workspace: Uuid,
        dest: &egret_dbt::pipeline_notify::StepDestination,
        notice: &egret_dbt::RunNotice,
    ) -> Result<(), String> {
        use egret_dbt::pipeline_notify::{destination_key, StepDestination};
        let key = destination_key(dest);
        let email = matches!(dest, StepDestination::Email { .. });
        if email {
            // The old path, byte for byte: through `send`.
            let StepDestination::Email { address } = dest else {
                unreachable!()
            };
            let target = egret_dbt_api::DbtNotifyTarget {
                kind: egret_dbt_api::DbtNotifyKind::Email,
                target: address.clone(),
            };
            return self.send(workspace, &target, notice).await;
        }
        let signed = matches!(
            dest,
            StepDestination::Webhook {
                signing_key: Some(_),
                ..
            }
        );
        STEP_SENT.lock().unwrap().push((
            workspace,
            format!("{dest:?}"),
            key.clone(),
            notice.status.clone(),
            notice.step.clone(),
            signed,
        ));
        if key.contains("slow") {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
        if key.contains("broken") {
            // What a receiver says: it names the address. None of it may reach a log or the audit.
            return Err(format!("receiver said no to {key}"));
        }
        Ok(())
    }
}

/// The dbt routes over `db`, with a session manager when `studio` is given. One call is one
/// egret process.
#[allow(clippy::too_many_arguments)]
fn mount(
    db: &Db,
    pdp: &Arc<dyn egret_core::authz::Pdp>,
    secrets: &egret_secrets::WorkspaceSecretStore,
    audit_tx: &egret_audit::AuditSink,
    studio: Option<Studio>,
    exec: Option<Arc<dyn egret_dbt::JobExecutor>>,
    flows: Option<Arc<dyn egret_dbt_api::ports::JobFlowPort>>,
    pipeline_flows: Option<Arc<dyn egret_dbt_api::ports::PipelineFlowPort>>,
    ws: Uuid,
) -> (
    axum::Router,
    Option<Arc<egret_dbt::SessionManager>>,
    DbtState,
) {
    let db = db.clone();
    let audit_tx = audit_tx.clone();
    let sink = audit_tx.clone();
    let manager = studio.map(|s| {
        let m = egret_dbt::SessionManager::new(
            egret_dbt::SessionRepo::new(db.clone()),
            s.launcher,
            s.provisioner,
            s.idle,
            std::time::Duration::from_secs(5),
        );
        m.set_audit(sink.clone());
        m
    });
    let st = DbtState {
        plan_key: Arc::new(b"test-plan-key".to_vec()),
        sessions: sessions(&db),
        workspaces: WorkspaceRepo::new(db.clone()),
        authz: Authorizer::new(db.clone()),
        pdp: pdp.clone(),
        projects: egret_dbt::ProjectRepo::new(db.clone()),
        secrets: secrets.clone(),
        audit: audit_tx.clone(),
        egress_policy: egret_egress::SsrfPolicy {
            allow_hosts: vec!["git.example.test".into(), "other.example.test".into()],
        },
        resolver: Arc::new(FakeResolver),
        airflow_enabled: true,
        branches: Arc::new(FakeBranches),
        subdirectories: Arc::new(FakeSubdirectories),
        commits: Arc::new(FakeCommits),
        studio: manager.clone(),
        supported_dbt_versions: vec!["1.10"],
        supported_job_dbt_versions: vec!["1.10"],
        runs: egret_dbt::Runs {
            repo: egret_dbt::InvocationRepo::new(db.clone()),
            engines: egret_dbt::EngineDirectory::new(db.clone()),
            tokens: Arc::new(FakeTokens),
            token_ttl_s: 3600,
        },
        jobs: egret_dbt::JobRunner::new(
            egret_dbt::RunRepo::new(db.clone()).with_secrets(secrets.clone()),
            exec,
            Arc::new(FakeTokens),
            egret_dbt::EngineDirectory::new(db.clone()),
            audit_tx.clone(),
        )
        .for_workspace(ws)
        .with_notifier(Arc::new(MailRecorder))
        .with_notify_access(Arc::new(FakeNotifyAccess), Arc::new(FakeNotifySecrets)),
        flows,
        pipeline_flows,
        changes: egret_dbt::ChangeRepo::new(db.clone()),
        ci: egret_dbt::CiRepo::new(db.clone()),
        ci_stale_days: 14,
        preview_enabled: false,
        engine_sql: None,
        objects: None,
        release_hook: Default::default(),
        asset_hook: Default::default(),
        script: None,
        githosts: Arc::new(FakeGitHosts),
        public_url: "https://egret.example.test".into(),
        hooks: egret_dbt::Hooks::new(true),
        planning: egret_dbt::planning::Planning::new(db.clone()),
    };
    let router = router_of(&st);
    (router, manager, st)
}

pub fn sessions(db: &Db) -> SessionService {
    SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    )
}

/// Session-launcher wiring for a test; `None` leaves the session routes at 501.
pub struct Studio {
    pub launcher: Arc<dyn egret_dbt::DbtSessionLauncher>,
    pub provisioner: Arc<dyn egret_dbt::PersonalSchemaProvisioner>,
    pub idle: std::time::Duration,
}

impl Fixture {
    pub async fn new() -> Self {
        Self::with_studio(None).await
    }

    /// A fixture on `url` instead of the database this test binary shares: for a test whose
    /// work locks a table the binary's other tests also read (`egret_test_db::fresh` gives one).
    #[allow(dead_code)]
    pub async fn new_on(url: &str) -> Self {
        Self::build_on(url, None, None, None, None).await
    }

    pub async fn with_studio(studio: Option<Studio>) -> Self {
        Self::build(studio, None, None, None).await
    }

    /// Job runs go to `exec` (a fake pod in tests).
    #[allow(dead_code)]
    pub async fn with_executor(exec: Arc<dyn egret_dbt::JobExecutor>) -> Self {
        Self::build(None, Some(exec), None, None).await
    }

    /// As `with_executor`, and the hidden flows of scheduled jobs go to `flows`.
    #[allow(dead_code)]
    pub async fn with_flows(
        exec: Arc<dyn egret_dbt::JobExecutor>,
        flows: Arc<dyn egret_dbt_api::ports::JobFlowPort>,
    ) -> Self {
        Self::build(None, Some(exec), Some(flows), None).await
    }

    /// As `with_executor`, and the hidden flows of scheduled pipelines go to `flows`.
    #[allow(dead_code)]
    pub async fn with_pipeline_flows(
        exec: Arc<dyn egret_dbt::JobExecutor>,
        flows: Arc<dyn egret_dbt_api::ports::PipelineFlowPort>,
    ) -> Self {
        Self::build(None, Some(exec), None, Some(flows)).await
    }

    /// The same fixture offering these dbt minors in sessions and jobs (the runtime set a
    /// config would give).
    #[allow(dead_code)]
    pub fn with_supported_dbt_versions(mut self, versions: Vec<&'static str>) -> Self {
        self.state.supported_job_dbt_versions = versions.clone();
        self.state.supported_dbt_versions = versions;
        self.router = router_of(&self.state);
        self
    }

    /// The same fixture offering these dbt minors to job runs only (a process job executor on a
    /// server whose sessions use the pod images, say).
    #[allow(dead_code)]
    pub fn with_job_supported_dbt_versions(mut self, versions: Vec<&'static str>) -> Self {
        self.state.supported_job_dbt_versions = versions;
        self.router = router_of(&self.state);
        self
    }

    /// The same fixture with `wait.object` locations looked at by `probe` at validate and release.
    #[allow(dead_code)]
    pub fn with_objects(mut self, probe: Arc<dyn egret_dbt::pipeline_wait::ObjectProbe>) -> Self {
        self.state.objects = Some(probe);
        self.router = router_of(&self.state);
        self
    }

    /// The same fixture on a server with `airflow.enabled = false`, the default.
    #[allow(dead_code)]
    pub fn without_airflow(mut self) -> Self {
        self.state.airflow_enabled = false;
        self.router = router_of(&self.state);
        self
    }

    /// The same fixture whose save-time subdirectory probe is `probe`.
    #[allow(dead_code)]
    pub fn with_commits(mut self, commits: Arc<dyn egret_dbt::CommitInspector>) -> Self {
        self.state.commits = commits;
        self.router = router_of(&self.state);
        self
    }

    #[allow(dead_code)]
    pub fn with_subdirectories(mut self, probe: Arc<dyn egret_dbt::SubdirectoryProbe>) -> Self {
        self.state.subdirectories = probe;
        self.router = router_of(&self.state);
        self
    }

    async fn build(
        studio: Option<Studio>,
        exec: Option<Arc<dyn egret_dbt::JobExecutor>>,
        flows: Option<Arc<dyn egret_dbt_api::ports::JobFlowPort>>,
        pipeline_flows: Option<Arc<dyn egret_dbt_api::ports::PipelineFlowPort>>,
    ) -> Self {
        let url = egret_test_db::url()
            .await
            .expect("test database (DATABASE_URL)");
        Self::build_on(&url, studio, exec, flows, pipeline_flows).await
    }

    async fn build_on(
        url: &str,
        studio: Option<Studio>,
        exec: Option<Arc<dyn egret_dbt::JobExecutor>>,
        flows: Option<Arc<dyn egret_dbt_api::ports::JobFlowPort>>,
        pipeline_flows: Option<Arc<dyn egret_dbt_api::ports::PipelineFlowPort>>,
    ) -> Self {
        let db = Db::connect(url, 5).await.expect("connect");
        let tag = Uuid::new_v4().simple().to_string();
        let owner = UserRepo::new(db.clone())
            .insert_local(&format!("dbt-owner-{tag}@egret.test"), "Owner", "x")
            .await
            .expect("owner");
        let slug = format!("dbt{tag}");
        let ws = WorkspaceRepo::new(db.clone())
            .create(&slug, "dbt", owner)
            .await
            .expect("ws")
            .id;
        seed_roles(&db).await;
        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let (audit_tx, audit_rx) = egret_audit::AuditSink::new(256);
        let vault = egret_secrets::SecretStore::new(
            db.clone(),
            Some(egret_secrets::Crypto::new(&[7u8; 32]).expect("test key")),
        );
        let secrets = egret_secrets::WorkspaceSecretStore::new(db.clone(), vault);
        let (router, manager, state) = mount(
            &db,
            &pdp,
            &secrets,
            &audit_tx,
            studio,
            exec.clone(),
            flows,
            pipeline_flows,
            ws.0,
        );
        Self {
            db,
            router,
            owner,
            ws,
            slug,
            audit: tokio::sync::Mutex::new(audit_rx),
            secrets,
            studio: manager,
            state,
            pdp,
            audit_tx,
        }
    }

    /// The same process with the data preview switched on and `sql` as the engine reader.
    #[allow(dead_code)]
    pub fn with_preview(mut self, sql: Arc<dyn egret_dbt::EngineSql>) -> Self {
        self.state.preview_enabled = true;
        self.state.engine_sql = Some(sql);
        self.router = router_of(&self.state);
        self
    }

    /// The same process with a container runner for `script.container` steps.
    #[allow(dead_code)]
    pub fn with_script(mut self, port: Arc<dyn egret_dbt_api::ports::ScriptRunPort>) -> Self {
        self.state.script = Some(port);
        self.router = router_of(&self.state);
        self
    }

    /// Another egret process on the same database and workspace: its own session manager (its
    /// own owner id and runtime map) and launcher, behind its own router.
    #[allow(dead_code)]
    pub fn replica(&self, studio: Studio) -> (axum::Router, Arc<egret_dbt::SessionManager>) {
        let (router, mgr, _) = mount(
            &self.db,
            &self.pdp,
            &self.secrets,
            &self.audit_tx,
            Some(studio),
            None,
            None,
            None,
            self.ws.0,
        );
        (router, mgr.expect("studio given"))
    }

    /// The same routes behind a policy engine that fails (an internal error, not a refusal)
    /// whenever it is asked about `action`, and otherwise answers like the real one.
    #[allow(dead_code)]
    pub fn router_failing_on(&self, action: &'static str) -> axum::Router {
        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(FailingOn {
            action,
            inner: self.pdp.clone(),
        });
        mount(
            &self.db,
            &pdp,
            &self.secrets,
            &self.audit_tx,
            None,
            None,
            None,
            None,
            self.ws.0,
        )
        .0
    }

    /// POST to the public webhook route with raw headers; no session.
    #[allow(dead_code)]
    pub async fn hook(
        &self,
        slug: &str,
        project: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method("POST")
            .uri(format!("/api/hooks/dbt/{slug}/{project}/github"));
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let resp = self
            .router
            .clone()
            .oneshot(b.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Send through another replica's router (see `replica`).
    #[allow(dead_code)]
    pub async fn send_via(
        &self,
        router: &axum::Router,
        method: &str,
        rest: &str,
        who: &User,
        body: &str,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(format!("/api/ws/{}/dbt{rest}", self.slug));
        b = if method == "GET" {
            b.header("Cookie", format!("egret_session={}", who.token))
        } else {
            b.header(
                "Cookie",
                format!("egret_session={}; egret_csrf=c1", who.token),
            )
            .header("x-egret-csrf", "c1")
        };
        let req = b
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A `ws_admin` who also holds the platform `platform_admin` role (a direct grant).
    #[allow(dead_code)]
    pub async fn platform_admin(&self) -> User {
        let u = self.member("ws_admin").await;
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
             SELECT 'user', $1, id, 'platform', NULL FROM roles \
             WHERE scope = 'platform' AND name = 'platform_admin' ON CONFLICT DO NOTHING",
        )
        .bind(u.id)
        .execute(&self.db.pool)
        .await
        .expect("platform grant");
        u
    }

    pub async fn member(&self, role: &str) -> User {
        let email = format!("dbt-u-{}@egret.test", Uuid::new_v4().simple());
        self.member_with_email(role, &email).await
    }

    /// A member whose email is the one given (unique across the database).
    #[allow(dead_code)]
    pub async fn member_with_email(&self, role: &str, email: &str) -> User {
        let email = email.to_string();
        let id = UserRepo::new(self.db.clone())
            .insert_local(&email, "U", "x")
            .await
            .expect("user");
        let token = sessions(&self.db)
            .create(id, "test", "127.0.0.1")
            .await
            .expect("session")
            .token;
        MemberRepo::new(self.db.clone())
            .add(self.ws, "user", id.0, role, self.owner)
            .await
            .expect("member");
        User {
            token,
            id: id.0,
            email,
        }
    }

    /// A job runner with no launcher (`dbt.job_executor = none`) auditing into its own sink.
    #[allow(dead_code)]
    pub fn runner_without_launcher(
        &self,
    ) -> (
        egret_dbt::JobRunner,
        tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>,
    ) {
        let (tx, rx) = egret_audit::AuditSink::new(64);
        let jobs = egret_dbt::JobRunner::new(
            egret_dbt::RunRepo::new(self.db.clone()).with_secrets(self.secrets.clone()),
            None,
            Arc::new(FakeTokens),
            egret_dbt::EngineDirectory::new(self.db.clone()),
            tx,
        )
        .for_workspace(self.ws.0);
        (jobs, rx)
    }

    pub async fn set_feature(&self, enabled: bool) {
        sqlx::query(
            "INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ($1, 'dbt', $2) \
             ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = EXCLUDED.enabled",
        )
        .bind(self.ws.0)
        .bind(enabled)
        .execute(&self.db.pool)
        .await
        .expect("set feature");
    }

    /// A dbt project of this workspace with a GitHub connection.
    #[allow(dead_code)]
    pub async fn connect_github(&self) -> Uuid {
        let db_id: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
             VALUES ($1, 'trino', '127.0.0.1', 1, $2) RETURNING id",
        )
        .bind(format!("db-{}", Uuid::new_v4().simple()))
        .bind(self.ws.0)
        .fetch_one(&self.db.pool)
        .await
        .expect("database");
        let project: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
             VALUES ($1, $2, 'https://git.example.test/acme/shop.git', $3, 'dev') RETURNING id",
        )
        .bind(self.ws.0)
        .bind(format!("shop-{}", Uuid::new_v4().simple()))
        .bind(db_id)
        .fetch_one(&self.db.pool)
        .await
        .expect("project");
        let token: Uuid = self
            .secrets
            .create_typed(
                Some(self.ws.0),
                &format!("gh-{}", Uuid::new_v4().simple()),
                None,
                "kubernetes.io/basic-auth",
                &[("username", "bot"), ("password", "tok")]
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .into(),
            )
            .await
            .expect("secret");
        sqlx::query(
            "INSERT INTO dbt.git_hosts (project_id, kind, token_secret_id) \
             VALUES ($1, 'github', $2)",
        )
        .bind(project)
        .bind(token)
        .execute(&self.db.pool)
        .await
        .expect("git host");
        project
    }

    pub async fn send(
        &self,
        method: &str,
        rest: &str,
        who: Option<&User>,
        csrf: bool,
    ) -> (StatusCode, Value) {
        self.send_json(method, rest, who, csrf, "{}").await
    }

    pub async fn send_json(
        &self,
        method: &str,
        rest: &str,
        who: Option<&User>,
        csrf: bool,
        body: &str,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(format!("/api/ws/{}/dbt{rest}", self.slug));
        if let Some(u) = who {
            b = if csrf {
                b.header(
                    "Cookie",
                    format!("egret_session={}; egret_csrf=c1", u.token),
                )
                .header("x-egret-csrf", "c1")
            } else {
                b.header("Cookie", format!("egret_session={}", u.token))
            };
        }
        let req = b
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

impl Fixture {
    /// GET with the body as text (for `text/event-stream`).
    pub async fn get_text(&self, rest: &str, who: &User) -> (StatusCode, String) {
        let req = Request::builder()
            .method("GET")
            .uri(format!("/api/ws/{}/dbt{rest}", self.slug))
            .header("Cookie", format!("egret_session={}", who.token))
            .body(Body::empty())
            .unwrap();
        let resp = self.router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The sink the fixture's audit events go to (for code that is not behind a route).
    #[allow(dead_code)]
    pub fn audit_sink(&self) -> egret_audit::AuditSink {
        self.audit_tx.clone()
    }

    /// Audit events emitted since the last call (non-blocking).
    pub async fn drain_audit(&self) -> Vec<egret_audit::AuditEvent> {
        let mut rx = self.audit.lock().await;
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

/// Insert an engine connection in `ws`. `mechanism`: `Some("ranger"|"opa")` links a provisioned
/// engine under that policy profile; `None` is a plain registered connection (no engine).
pub async fn engine(
    fx: &Fixture,
    ws: Uuid,
    kind: &str,
    mechanism: Option<&str>,
    port: i32,
) -> Uuid {
    let tag = Uuid::new_v4().simple().to_string();
    let engine_id: Option<Uuid> = match mechanism {
        None => None,
        Some(m) => {
            // The `trino` service type is normally seeded at boot; make it exist here.
            sqlx::query(
                "INSERT INTO policy.authz_service_defs (id, name, def_jsonb) \
                 VALUES (7700001, 'trino', '{}'::jsonb) ON CONFLICT DO NOTHING",
            )
            .execute(&fx.db.pool)
            .await
            .expect("service def");
            let svc: i64 = sqlx::query_scalar(
                "INSERT INTO policy.authz_services (name, type, mechanism) \
                 VALUES ($1, 'trino', $2) RETURNING id",
            )
            .bind(format!("dbt-svc-{tag}"))
            .bind(m)
            .fetch_one(&fx.db.pool)
            .await
            .expect("authz service");
            Some(
                sqlx::query_scalar(
                    "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
                     VALUES ($1,'trino','egret','{}'::jsonb,$2) RETURNING id",
                )
                .bind(format!("dbt-eng-{tag}"))
                .bind(svc)
                .fetch_one(&fx.db.pool)
                .await
                .expect("engine"),
            )
        }
    };
    sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id, engine_id) \
         VALUES ($1,$2,'127.0.0.1',$3,$4,$5) RETURNING id",
    )
    .bind(format!("dbt-db-{tag}"))
    .bind(kind)
    .bind(port)
    .bind(ws)
    .bind(engine_id)
    .fetch_one(&fx.db.pool)
    .await
    .expect("database")
}

/// A connection whose engine the schema does not allow (as an older row or a restored dump could
/// hold): the CHECK is dropped and re-added `NOT VALID` in one transaction, like `gateway.rs`.
pub async fn unknown_engine(fx: &Fixture, ws: Uuid, kind: &str) -> Uuid {
    let name = format!("dbt-odd-{}-{}", kind, Uuid::new_v4().simple());
    let mut tx = fx.db.pool.begin().await.expect("begin");
    sqlx::query("ALTER TABLE query.databases DROP CONSTRAINT databases_engine_check")
        .execute(&mut *tx)
        .await
        .expect("drop check");
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1,$2,'127.0.0.1',1,$3) RETURNING id",
    )
    .bind(name)
    .bind(kind)
    .bind(ws)
    .fetch_one(&mut *tx)
    .await
    .expect("odd database");
    sqlx::query(
        "ALTER TABLE query.databases ADD CONSTRAINT databases_engine_check \
         CHECK (engine = ANY (ARRAY['trino'::text, 'starrocks'::text])) NOT VALID",
    )
    .execute(&mut *tx)
    .await
    .expect("re-add check");
    tx.commit().await.expect("commit");
    id
}

/// Engine tokens without a signer: the value is recognisable so tests can assert it never leaks.
pub struct FakeTokens;

#[async_trait::async_trait]
impl egret_dbt::DbtEngineTokens for FakeTokens {
    async fn mint(&self, user: Uuid, ttl_s: u64) -> Result<egret_dbt::EngineIdentity, String> {
        Ok(egret_dbt::EngineIdentity {
            username: format!("u{}", user.simple()),
            token: format!("TEST-ENGINE-JWT-ttl{ttl_s}"),
        })
    }

    async fn mint_service(
        &self,
        name: &str,
        ttl_s: u64,
    ) -> Result<egret_dbt::EngineIdentity, String> {
        if DISABLED.lock().unwrap().iter().any(|n| n == name) {
            return Err("the principal is disabled".into());
        }
        Ok(egret_dbt::EngineIdentity {
            username: name.to_string(),
            token: format!("TEST-SERVICE-JWT-ttl{ttl_s}"),
        })
    }
}

static DISABLED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// From now on `FakeTokens` refuses to mint for `name` (a disabled run-as principal). Names carry
/// the test's own workspace slug, so tests do not disturb each other.
#[allow(dead_code)]
pub fn disable_principal(name: &str) {
    DISABLED.lock().unwrap().push(name.to_string());
}

type Forge = std::collections::HashMap<String, Vec<egret_dbt::githost::PrInfo>>;
static FORGE: std::sync::LazyLock<std::sync::Mutex<Forge>> =
    std::sync::LazyLock::new(Default::default);

pub type MergePause = std::sync::Arc<tokio::sync::Notify>;
type MergePauses = std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, (MergePause, MergePause)>>,
>;
static MERGE_PAUSE: MergePauses = std::sync::LazyLock::new(Default::default);

/// Pauses the next successful `merge_pr` of `repo` after the host has applied the merge and
/// before it answers: returns `(entered, release)`. The test waits on `entered`, lets a
/// webhook land first, then notifies `release`.
#[allow(dead_code)]
pub fn forge_pause_merge(repo: &str) -> (MergePause, MergePause) {
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    MERGE_PAUSE
        .lock()
        .unwrap()
        .insert(repo.to_string(), (entered.clone(), release.clone()));
    (entered, release)
}

fn forge_get(repo: &str, n: i32) -> Option<egret_dbt::githost::PrInfo> {
    FORGE
        .lock()
        .unwrap()
        .get(repo)?
        .iter()
        .find(|p| p.number == n)
        .cloned()
}

/// The pull request as the host answers it: with the id of the repository now under the name.
fn with_repo_id(repo: &str, mut p: egret_dbt::githost::PrInfo) -> egret_dbt::githost::PrInfo {
    p.base_repo_id = refs(repo, |r| r.repo_id);
    p
}

fn forge_edit(
    repo: &str,
    n: i32,
    f: impl FnOnce(&mut egret_dbt::githost::PrInfo),
) -> Option<egret_dbt::githost::PrInfo> {
    let mut g = FORGE.lock().unwrap();
    let pr = g.get_mut(repo)?.iter_mut().find(|p| p.number == n)?;
    f(pr);
    Some(pr.clone())
}

/// Every pull request the stand-in forge holds for the repository.
#[allow(dead_code)]
pub fn forge_list(repo: &str) -> Vec<egret_dbt::githost::PrInfo> {
    FORGE.lock().unwrap().get(repo).cloned().unwrap_or_default()
}

/// Changes a pull request on the stand-in forge as if someone had done it on the host.
#[allow(dead_code)]
pub fn forge_change(repo: &str, n: i32, f: impl FnOnce(&mut egret_dbt::githost::PrInfo)) {
    forge_edit(repo, n, f).expect("pull request on the fake forge");
}

/// The pull request disappears from the host (every call about it fails afterwards).
#[allow(dead_code)]
pub fn forge_remove(repo: &str, n: i32) {
    FORGE
        .lock()
        .unwrap()
        .get_mut(repo)
        .unwrap()
        .retain(|p| p.number != n);
}

/// A pull request that exists only on the host (opened there, not through egress).
#[allow(dead_code)]
pub fn forge_open(repo: &str, head: &str, from_fork: bool) -> i32 {
    let mut g = FORGE.lock().unwrap();
    let list = g.entry(repo.to_string()).or_default();
    let number = list.len() as i32 + 1;
    list.push(egret_dbt::githost::PrInfo {
        number,
        title: format!("host pr {number}"),
        body: None,
        state: egret_dbt::githost::PrState::Open,
        merged: false,
        draft: false,
        head_branch: head.into(),
        head_sha: format!("{:040x}", number as u128 * 104729),
        head_repo: Some(if from_fork {
            "evil/fork".into()
        } else {
            repo.to_string()
        }),
        base_branch: "main".into(),
        base_sha: Some(format!("{:040x}", 1u32)),
        base_repo: repo.to_string(),
        base_repo_id: None,
        url: format!("https://git.example.test/{repo}/pull/{number}"),
        mergeable: Some(true),
        merged_sha: None,
        merged_at: None,
        author_login: "someone".into(),
        node_id: Some(format!("PR_{repo}_{number}")),
    });
    number
}

/// The branches of one fake repository besides `main`, and how it answers the next calls.
#[derive(Default)]
pub struct FakeRefs {
    /// The host's id of the repository; unset: the host names none.
    pub repo_id: Option<i64>,
    /// Set: the repository has this name now, and its old one is only forwarded.
    pub forwarded_to: Option<String>,
    /// The answer to a repository check.
    pub check_fails: Option<egret_dbt::githost::GitHostError>,
    /// Branch lists asked for.
    pub lists: usize,
    /// The answer to a branch list.
    pub list_fails: Option<egret_dbt::githost::GitHostError>,
    pub branches: std::collections::HashMap<String, String>,
    pub no_default: bool,
    /// `create_branch` answers this error; `true`: the branch stands on the host all the same.
    pub create_fails: Option<(egret_dbt::githost::GitHostError, bool)>,
    /// Every `branch_sha` after a `create_branch` call fails.
    pub lookups_fail_after_create: bool,
    /// `create_branch` waits for a permit before it answers.
    pub hold: Option<Arc<tokio::sync::Semaphore>>,
    /// `create_pr` answers this error.
    pub pr_fails: Option<egret_dbt::githost::GitHostError>,
    /// `create_branch` calls as (name, sha).
    pub calls: Vec<(String, String)>,
    /// How many commits every pull request of the repository has.
    pub commits: usize,
    /// The author name of those commits, "Some One" when unset.
    pub author_name: Option<String>,
    /// The answer to a commit list.
    pub commits_fail: Option<egret_dbt::githost::GitHostError>,
    /// The answer to a pull request read.
    pub read_fails: Option<egret_dbt::githost::GitHostError>,
    /// A push that lands while the next file list is read: the new head of the pull request.
    pub push_during_files: Option<String>,
    /// A push that is forced back while the next file list is read: the commit pushed and the
    /// files listed for it. The head is the old one again before and after.
    pub flip_during_files: Option<(String, Vec<egret_dbt::githost::ChangedFile>)>,
    /// Comparisons of two commits asked for.
    pub compares: usize,
    /// Pull request reads and file list reads asked for.
    pub pr_reads: usize,
    pub file_lists: usize,
}

pub static REFS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, FakeRefs>>,
> = std::sync::LazyLock::new(Default::default);

/// Reads or changes the fake refs of one repository.
#[allow(dead_code)]
pub fn refs<T>(repo: &str, f: impl FnOnce(&mut FakeRefs) -> T) -> T {
    f(REFS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(repo.to_string())
        .or_default())
}

pub fn main_sha() -> String {
    format!("{:040x}", 1u32)
}

/// A git host that answers by token: `bad-token` is refused, `down-token` is unreachable,
/// `err-token` gets a host error, anything else is fine with the `repo` scope.
pub struct FakeGitHosts;

struct FakeHost(String);

impl egret_dbt::githost::GitHostFactory for FakeGitHosts {
    fn open(&self, _api: Option<&str>, token: &str) -> Arc<dyn egret_dbt::githost::GitHost> {
        Arc::new(FakeHost(token.to_string()))
    }
}

#[async_trait::async_trait]
impl egret_dbt::githost::GitHost for FakeHost {
    async fn list_commits(
        &self,
        repo: &str,
        _number: i32,
    ) -> egret_dbt::githost::GitHostResult<(Vec<egret_dbt::githost::HostCommit>, bool)> {
        refs(repo, |r| {
            if let Some(e) = r.commits_fail.clone() {
                return Err(e);
            }
            let max = egret_dbt::githost::MAX_PR_COMMITS;
            let items = (1..=r.commits.min(max))
                .map(|i| egret_dbt::githost::HostCommit {
                    sha: format!("{i:040x}"),
                    message_first_line: format!("commit {i}"),
                    author_name: r.author_name.clone().unwrap_or_else(|| "Some One".into()),
                    author_login: (i == 1).then(|| "someone".to_string()),
                    committed_at: chrono::DateTime::from_timestamp(1_700_000_000 + i as i64, 0)
                        .unwrap(),
                })
                .collect();
            Ok((items, r.commits > max))
        })
    }
    async fn list_branches(
        &self,
        repo: &str,
        prefix: &str,
    ) -> egret_dbt::githost::GitHostResult<(Vec<String>, bool)> {
        refs(repo, |r| {
            r.lists += 1;
            if let Some(e) = r.list_fails.clone() {
                return Err(e);
            }
            let mut names: Vec<String> = r.branches.keys().cloned().collect();
            names.push("main".into());
            names.retain(|n| n.starts_with(prefix));
            names.sort();
            // As the real host: 3 pages without a prefix, everything with one.
            let more = prefix.is_empty() && names.len() > 300;
            if more {
                names.truncate(300);
            }
            Ok((names, more))
        })
    }
    async fn branch_sha(
        &self,
        repo: &str,
        branch: &str,
    ) -> egret_dbt::githost::GitHostResult<Option<String>> {
        refs(repo, |r| {
            if r.lookups_fail_after_create && !r.calls.is_empty() {
                return Err(egret_dbt::githost::GitHostError::Unreachable);
            }
            if branch == "main" {
                return Ok((!r.no_default).then(main_sha));
            }
            Ok(r.branches.get(branch).cloned())
        })
    }
    async fn create_branch(
        &self,
        repo: &str,
        name: &str,
        sha: &str,
    ) -> egret_dbt::githost::GitHostResult<()> {
        let hold = refs(repo, |r| {
            r.calls.push((name.into(), sha.into()));
            r.hold.clone()
        });
        if let Some(h) = hold {
            h.acquire().await.expect("gate").forget();
        }
        refs(repo, |r| {
            if let Some((e, stands)) = r.create_fails.clone() {
                if stands {
                    r.branches.insert(name.into(), sha.into());
                }
                return Err(e);
            }
            if r.branches.contains_key(name) {
                return Err(egret_dbt::githost::GitHostError::Host(
                    "422 Reference already exists".into(),
                ));
            }
            r.branches.insert(name.into(), sha.into());
            Ok(())
        })
    }
    async fn check(
        &self,
        repo: &str,
    ) -> egret_dbt::githost::GitHostResult<egret_dbt::githost::TokenInfo> {
        use egret_dbt::githost::GitHostError as E;
        match self.0.as_str() {
            "bad-token" => Err(E::Unauthorized),
            "down-token" => Err(E::Unreachable),
            "err-token" => Err(E::Host("500 boom".into())),
            _ if refs(repo, |r| r.check_fails.is_some()) => {
                Err(refs(repo, |r| r.check_fails.clone()).expect("just seen"))
            }
            _ => Ok(egret_dbt::githost::TokenInfo {
                scopes: vec!["repo".into()],
                repository_id: refs(repo, |r| r.repo_id),
                full_name: refs(repo, |r| r.forwarded_to.clone()).or_else(|| Some(repo.into())),
            }),
        }
    }
    async fn create_pr(
        &self,
        repo: &str,
        n: &egret_dbt::githost::NewPr,
    ) -> egret_dbt::githost::GitHostResult<egret_dbt::githost::PrInfo> {
        if let Some(e) = refs(repo, |r| r.pr_fails.clone()) {
            return Err(e);
        }
        let mut f = FORGE.lock().unwrap();
        let list = f.entry(repo.to_string()).or_default();
        let number = list.len() as i32 + 1;
        let pr = egret_dbt::githost::PrInfo {
            number,
            title: n.title.clone(),
            body: n.body.clone(),
            state: egret_dbt::githost::PrState::Open,
            merged: false,
            draft: n.draft,
            head_branch: n.head.clone(),
            head_sha: format!("{:040x}", number as u128 * 7919),
            head_repo: Some(repo.to_string()),
            base_branch: n.base.clone(),
            base_sha: Some(format!("{:040x}", 1u32)),
            base_repo: repo.to_string(),
            base_repo_id: None,
            url: format!("https://git.example.test/{repo}/pull/{number}"),
            mergeable: Some(true),
            merged_sha: None,
            merged_at: None,
            author_login: "bot".into(),
            node_id: Some(format!("PR_{repo}_{number}")),
        };
        list.push(pr.clone());
        drop(f);
        Ok(with_repo_id(repo, pr))
    }
    async fn get_pr(
        &self,
        repo: &str,
        n: i32,
    ) -> egret_dbt::githost::GitHostResult<egret_dbt::githost::PrInfo> {
        if let Some(e) = refs(repo, |r| {
            r.pr_reads += 1;
            r.read_fails.clone()
        }) {
            return Err(e);
        }
        forge_get(repo, n)
            .map(|p| with_repo_id(repo, p))
            .ok_or(egret_dbt::githost::GitHostError::NotFound)
    }
    async fn update_pr(
        &self,
        repo: &str,
        n: i32,
        p: &egret_dbt::githost::PrPatch,
    ) -> egret_dbt::githost::GitHostResult<egret_dbt::githost::PrInfo> {
        forge_edit(repo, n, |pr| {
            if let Some(t) = &p.title {
                pr.title = t.clone();
            }
            if let Some(b) = &p.body {
                pr.body = Some(b.clone());
            }
            if let Some(s) = p.state {
                pr.state = s;
            }
        })
        .map(|p| with_repo_id(repo, p))
        .ok_or(egret_dbt::githost::GitHostError::NotFound)
    }
    async fn set_draft(&self, node: &str, draft: bool) -> egret_dbt::githost::GitHostResult<()> {
        let mut f = FORGE.lock().unwrap();
        for pr in f.values_mut().flatten() {
            if pr.node_id.as_deref() == Some(node) {
                pr.draft = draft;
            }
        }
        Ok(())
    }
    async fn list_open_prs(
        &self,
        repo: &str,
        _: usize,
    ) -> egret_dbt::githost::GitHostResult<Vec<egret_dbt::githost::PrInfo>> {
        let open: Vec<_> = FORGE
            .lock()
            .unwrap()
            .get(repo)
            .map(|l| {
                l.iter()
                    .filter(|p| p.state == egret_dbt::githost::PrState::Open)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        Ok(open.into_iter().map(|p| with_repo_id(repo, p)).collect())
    }
    async fn list_reviews(
        &self,
        repo: &str,
        n: i32,
    ) -> egret_dbt::githost::GitHostResult<Vec<egret_dbt::githost::HostReview>> {
        Ok(REVIEWS
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.0 == repo && r.1 == n)
            .map(|r| r.2.clone())
            .collect())
    }
    async fn list_pr_files(
        &self,
        repo: &str,
        n: i32,
        cap: usize,
    ) -> egret_dbt::githost::GitHostResult<egret_dbt::githost::ChangedFiles> {
        let mut all = PR_FILES
            .lock()
            .unwrap()
            .get(&(repo.to_string(), n))
            .cloned()
            .unwrap_or_default();
        let mut head = forge_get(repo, n).map(|p| p.head_sha);
        let (push, flip) = refs(repo, |r| {
            r.file_lists += 1;
            (r.push_during_files.take(), r.flip_during_files.take())
        });
        if let Some(sha) = push {
            forge_change(repo, n, |pr| pr.head_sha = sha);
        }
        if let (Some((sha, files)), Some(back)) = (flip, head.clone()) {
            forge_change(repo, n, |pr| pr.head_sha = sha.clone());
            all = files;
            head = Some(sha);
            forge_change(repo, n, |pr| pr.head_sha = back);
        }
        // As GitHub: an entry that is still there names the commit, a removed one the base.
        let named_heads = head
            .into_iter()
            .filter(|_| all.iter().any(|f| f.status != "removed"))
            .collect();
        Ok(egret_dbt::githost::ChangedFiles {
            truncated: all.len() > cap,
            files: all.into_iter().take(cap).collect(),
            named_heads,
        })
    }
    async fn compare_files(
        &self,
        repo: &str,
        _base: &str,
        head: &str,
    ) -> egret_dbt::githost::GitHostResult<egret_dbt::githost::ChangedFiles> {
        refs(repo, |r| r.compares += 1);
        let n = FORGE
            .lock()
            .unwrap()
            .get(repo)
            .and_then(|l| l.iter().find(|p| p.head_sha == head).map(|p| p.number));
        let all = n
            .and_then(|n| {
                PR_FILES
                    .lock()
                    .unwrap()
                    .get(&(repo.to_string(), n))
                    .cloned()
            })
            .unwrap_or_default();
        let max = egret_dbt::githost::MAX_COMPARE_FILES;
        Ok(egret_dbt::githost::ChangedFiles {
            truncated: all.len() >= max,
            files: all.into_iter().take(max).collect(),
            named_heads: Vec::new(),
        })
    }
    async fn tree_changes(
        &self,
        repo: &str,
        _base: &str,
        head: &str,
    ) -> egret_dbt::githost::GitHostResult<egret_dbt::githost::ChangedFiles> {
        let n = FORGE
            .lock()
            .unwrap()
            .get(repo)
            .and_then(|l| l.iter().find(|p| p.head_sha == head).map(|p| p.number));
        let files = n
            .and_then(|n| {
                PR_FILES
                    .lock()
                    .unwrap()
                    .get(&(repo.to_string(), n))
                    .cloned()
            })
            .unwrap_or_default();
        Ok(egret_dbt::githost::ChangedFiles {
            files,
            truncated: false,
            named_heads: Vec::new(),
        })
    }
    async fn get_file(
        &self,
        repo: &str,
        path: &str,
        _sha: &str,
        _max: usize,
    ) -> egret_dbt::githost::GitHostResult<Option<egret_dbt::githost::FileContent>> {
        Ok(FILES
            .lock()
            .unwrap()
            .get(&(repo.to_string(), path.to_string()))
            .map(|t| egret_dbt::githost::FileContent { text: t.clone() }))
    }
    async fn merge_pr(
        &self,
        repo: &str,
        n: i32,
        head: &str,
        method: &str,
        title: &str,
        _msg: &str,
    ) -> egret_dbt::githost::GitHostResult<egret_dbt::githost::MergeOutcome> {
        use egret_dbt::githost::MergeOutcome as M;
        MERGE_CALLS.lock().unwrap().push((
            repo.to_string(),
            n,
            head.to_string(),
            method.to_string(),
            title.to_string(),
        ));
        let scripted = MERGE_SCRIPT.lock().unwrap().get(repo).cloned();
        if let Some(r) = scripted {
            return r;
        }
        if forge_get(repo, n).is_some_and(|p| p.head_sha != head) {
            return Ok(M::HeadChanged);
        }
        let sha = format!("{:040x}", 0xabcdu32 + n as u32);
        forge_edit(repo, n, |pr| {
            pr.state = egret_dbt::githost::PrState::Closed;
            pr.merged = true;
            pr.merged_sha = Some(sha.clone());
        });
        let pause = MERGE_PAUSE.lock().unwrap().remove(repo);
        if let Some((entered, release)) = pause {
            entered.notify_one();
            release.notified().await;
        }
        Ok(M::Merged { sha })
    }
    async fn set_status(
        &self,
        repo: &str,
        sha: &str,
        context: &str,
        state: egret_dbt::githost::StatusState,
        _: &str,
        target: Option<&str>,
    ) -> egret_dbt::githost::GitHostResult<()> {
        TARGETS
            .lock()
            .unwrap()
            .push((repo.to_string(), target.map(str::to_string)));
        if STATUS_DOWN.lock().unwrap().iter().any(|r| r == repo) {
            return Err(egret_dbt::githost::GitHostError::NotFound);
        }
        STATUSES.lock().unwrap().push((
            repo.to_string(),
            sha.to_string(),
            context.to_string(),
            state.as_str().to_string(),
        ));
        Ok(())
    }
}

type ReviewLog = Vec<(String, i32, egret_dbt::githost::HostReview)>;
static REVIEWS: std::sync::Mutex<ReviewLog> = std::sync::Mutex::new(Vec::new());

/// A review left on the host (by someone on GitHub, not through egret).
#[allow(dead_code)]
pub fn forge_review(
    repo: &str,
    n: i32,
    id: &str,
    login: &str,
    state: egret_dbt::githost::HostReviewState,
    commit: &str,
) {
    REVIEWS.lock().unwrap().push((
        repo.to_string(),
        n,
        egret_dbt::githost::HostReview {
            id: id.to_string(),
            login: login.to_string(),
            state,
            commit_id: commit.to_string(),
            submitted_at: Some(chrono::Utc::now()),
            body: Some("from the host".into()),
        },
    ));
}

/// (repo, sha, context, state) of every status the fake host accepted.
type StatusLog = Vec<(String, String, String, String)>;
static STATUSES: std::sync::Mutex<StatusLog> = std::sync::Mutex::new(Vec::new());
static TARGETS: std::sync::Mutex<Vec<(String, Option<String>)>> = std::sync::Mutex::new(Vec::new());
static STATUS_DOWN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The statuses the fake host accepted for `repo`.
#[allow(dead_code)]
pub fn statuses(repo: &str) -> StatusLog {
    STATUSES
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.0 == repo)
        .cloned()
        .collect()
}

/// The target URL of every status the fake host was sent for `repo`.
#[allow(dead_code)]
pub fn targets(repo: &str) -> Vec<Option<String>> {
    TARGETS
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.0 == repo)
        .map(|t| t.1.clone())
        .collect()
}

/// While `down`, the fake host refuses `set_status` for `repo`.
#[allow(dead_code)]
pub fn statuses_down(repo: &str, down: bool) {
    let mut g = STATUS_DOWN.lock().unwrap();
    g.retain(|r| r != repo);
    if down {
        g.push(repo.to_string());
    }
}

// ── Files, contents and merges of the fake host (keyed by repository, so tests do not meet) ──

type MergeAnswer = egret_dbt::githost::GitHostResult<egret_dbt::githost::MergeOutcome>;

type PrFiles = std::collections::HashMap<(String, i32), Vec<egret_dbt::githost::ChangedFile>>;
type MergeCall = (String, i32, String, String, String);

static PR_FILES: std::sync::LazyLock<std::sync::Mutex<PrFiles>> =
    std::sync::LazyLock::new(Default::default);
static FILES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
> = std::sync::LazyLock::new(Default::default);
static MERGE_SCRIPT: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, MergeAnswer>>,
> = std::sync::LazyLock::new(Default::default);
static MERGE_CALLS: std::sync::Mutex<Vec<MergeCall>> = std::sync::Mutex::new(Vec::new());

/// The files the host lists for a pull request.
#[allow(dead_code)]
pub fn forge_files(repo: &str, n: i32, files: &[(&str, &str, i32, i32)]) {
    let v = files
        .iter()
        .map(|(p, st, a, d)| egret_dbt::githost::ChangedFile {
            path: (*p).into(),
            status: (*st).into(),
            previous_path: None,
            additions: *a,
            deletions: *d,
            patch: Some(format!("@@ -1 +1 @@\n-old {p}\n+new {p}")),
            blob_url: Some(format!("https://git.example.test/{repo}/blob/{p}")),
        })
        .collect();
    PR_FILES.lock().unwrap().insert((repo.into(), n), v);
}

/// [`forge_files`] with whole entries, for lists a tuple per file would not say.
#[allow(dead_code)]
pub fn forge_listed(repo: &str, n: i32, files: Vec<egret_dbt::githost::ChangedFile>) {
    PR_FILES.lock().unwrap().insert((repo.into(), n), files);
}

/// A file's text at any commit (the fake does not version files).
#[allow(dead_code)]
pub fn forge_file(repo: &str, path: &str, text: &str) {
    FILES
        .lock()
        .unwrap()
        .insert((repo.into(), path.into()), text.into());
}

/// What the host answers to every merge of this repository (default: merges when the head matches).
#[allow(dead_code)]
pub fn forge_merge_answer(repo: &str, a: MergeAnswer) {
    MERGE_SCRIPT.lock().unwrap().insert(repo.into(), a);
}

/// The merge calls the host got: `(number, head_sha, method, title)`.
#[allow(dead_code)]
pub fn forge_merge_calls(repo: &str) -> Vec<(i32, String, String, String)> {
    MERGE_CALLS
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.0 == repo)
        .map(|c| (c.1, c.2.clone(), c.3.clone(), c.4.clone()))
        .collect()
}

/// The job pod's own argument check (`dbt-image/egret_dbt_server/job.py`, `build_args`), run on a
/// command exactly as egret sent it: `Some(why)` when the pod would refuse the step. Fake
/// executors call it, so a command a caller builds cannot drift from what the pod accepts.
#[allow(dead_code)]
pub fn pod_refusal(command: &str, state_dir: &str) -> Option<String> {
    const CHECK: &str = "import sys\n\
        sys.path.insert(0, sys.argv[1])\n\
        from egret_dbt_server import job\n\
        try:\n    job.build_args(sys.argv[2], sys.argv[3])\n\
        except job.Refused as e:\n    print(e)\n    sys.exit(3)\n";
    let image = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dbt-image");
    let out = std::process::Command::new("python3")
        .args(["-I", "-B", "-c", CHECK, image, command, state_dir])
        .output()
        .expect("python3 runs the job pod's argument check");
    match out.status.code() {
        Some(0) => None,
        Some(3) => Some(String::from_utf8_lossy(&out.stdout).trim().to_string()),
        _ => panic!(
            "the job pod's argument check did not run: {}",
            String::from_utf8_lossy(&out.stderr)
        ),
    }
}
