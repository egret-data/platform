//! Library surface of the `egret` binary crate: composition-root helpers that
//! need their own unit/integration tests (e.g. the machine-IdP engine-token minter).
pub mod backfill_catalog_sa;
pub mod background;
pub mod bootstrap;
pub mod dbt_notify;
pub mod dbt_plan_mail;
pub mod engine_minter;
pub mod identity;
pub mod pipeline_object_probe;
pub mod reconfigurer;
pub mod sheets_mention_mail;
pub mod sheets_notify;
pub mod wap_schedule_notify;
pub mod workflow_secrets;

/// Governance SP2b: the OPA surface's state with its snapshot refresher
/// running, per `[governance.opa] enabled` (default off: `None`, nothing
/// spawned). `verifier` is the Ranger surface's engine credential verifier
/// (`None` while the Ranger surface is off, which also leaves OPA off). The
/// refresher stops when `shutdown` is cancelled, with the other background
/// loops. Lives here, not inline in `main`, so the gate line is tested.
pub fn start_opa_from_config(
    governance: &egret_config::GovernanceConfig,
    verifier: Option<
        std::sync::Arc<dyn egret_engine_mgmt_api::credential::EngineCredentialVerifier>,
    >,
    pool: sqlx::PgPool,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Option<(egret_perm_compile::OpaState, tokio::task::JoinHandle<()>)> {
    egret_perm_compile::start_opa(
        governance.opa.enabled,
        governance.opa.batch_body_limit_bytes,
        std::time::Duration::from_millis(governance.opa.body_read_timeout_ms),
        verifier,
        pool,
        shutdown.clone().cancelled_owned(),
    )
}

use anyhow::Context;
use egret_auth::groups::GroupRepo;
use egret_auth::users::UserRepo;
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
use egret_workspace::workspaces::WorkspaceRepo;

/// Grant an IdP (OIDC) group access to a workspace, idempotently. Resolves the
/// workspace by slug and the `added_by` admin by email (erroring if either is
/// missing, before any write), upserts the group by name, then records a group
/// workspace-membership with `role`.
pub async fn grant_group_to_workspace(
    db: &Db,
    workspace_slug: &str,
    group_name: &str,
    role: &str,
    admin_email: &str,
) -> anyhow::Result<()> {
    let ws = WorkspaceRepo::new(db.clone())
        .get_by_slug(workspace_slug)
        .await
        .context("looking up workspace")?
        .ok_or_else(|| anyhow::anyhow!("workspace not found: {workspace_slug}"))?;

    let admin = UserRepo::new(db.clone())
        .find_by_email(admin_email)
        .await
        .context("looking up admin")?
        .ok_or_else(|| anyhow::anyhow!("admin user not found: {admin_email}"))?;

    let group_id = GroupRepo::new(db.clone())
        .upsert_oidc_group(group_name)
        .await
        .context("upserting group")?;

    MemberRepo::new(db.clone())
        .add(ws.id, "group", group_id, role, admin.id)
        .await
        .context("adding group workspace-membership")?;
    Ok(())
}
