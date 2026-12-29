//! The deploy gate (P4.3-C): why a release cannot go to an environment yet, as the same
//! requirement list the merge gate returns. A pure function of `DeployFacts`; the caller gathers
//! the facts. `POST .../deployments` and `approve` ask the same pure rules (`required_approvals`,
//! `Standing::allows`), so the screen and the server cannot disagree.

use crate::env_access::{Standing, Want};
use crate::gate::{action, fix, req, settle_requirements};
use chrono::{DateTime, Utc};
use egret_dbt_api::*;
use uuid::Uuid;

/// A backfill over more partitions than this, in production, always needs an approval.
pub const BACKFILL_APPROVAL_ABOVE: u32 = 1;

/// Partitions counted for a backfill whose size the server cannot work out: many.
pub const UNKNOWN_PARTITIONS: u32 = u32::MAX;

/// The partitions a request backfills, worked out by the server. `None`: the request is not a
/// backfill. A declared count without a range cannot be checked, so it counts as many (fail
/// closed); the client's number is never used. `Err` when the range ends before it starts.
pub fn count_partitions(
    declared: Option<u32>,
    range: Option<(chrono::NaiveDate, chrono::NaiveDate)>,
) -> Result<Option<u32>, &'static str> {
    match (range, declared) {
        (Some((from, to)), _) => {
            if to < from {
                return Err("the backfill range ends before it starts");
            }
            let days = (to - from).num_days() + 1;
            Ok(Some(u32::try_from(days).unwrap_or(UNKNOWN_PARTITIONS)))
        }
        (None, Some(_)) => Ok(Some(UNKNOWN_PARTITIONS)),
        (None, None) => Ok(None),
    }
}

/// Whether a backfill of `partitions` in this environment must wait for an approval.
pub fn backfill_needs_approval(production: bool, partitions: Option<u32>) -> bool {
    production && partitions.is_some_and(|p| p > BACKFILL_APPROVAL_ABOVE)
}

/// Approvals a deployment needs: none for a rollback, the policy's number for a promotion, and at
/// least one for a production backfill over many partitions whatever the policy says.
pub fn required_approvals(
    policy: i32,
    promote: bool,
    production: bool,
    partitions: Option<u32>,
) -> i32 {
    if !promote {
        0
    } else if backfill_needs_approval(production, partitions) {
        policy.max(1)
    } else {
        policy
    }
}

/// The deployment of the environment that is still open (`deploying`, `pending_approval` or
/// `approved`).
#[derive(Debug, Clone)]
pub struct OpenFact {
    pub status: String,
    pub requested_by: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct DeployFacts {
    pub release_id: Uuid,
    pub environment_id: Uuid,
    pub kind: DbtDeployGateKind,
    pub evaluated_at: DateTime<Utc>,
    pub env_name: String,
    pub production: bool,
    pub holds_deploy: bool,
    pub standing: Standing,
    pub policy_required: i32,
    pub frozen: bool,
    pub open: Option<OpenFact>,
    /// The environment already runs this release.
    pub current: bool,
    /// The release was built from a commit no gated merge produced.
    pub out_of_process: bool,
    pub partitions: Option<u32>,
    pub viewer: Uuid,
    /// Under write-audit-publish: incremental models whose own `full_refresh` setting makes this
    /// deployment rebuild them from empty. Every other table that holds history is carried over.
    pub starts_again: Vec<String>,
}

pub fn evaluate_deploy_gate(f: &DeployFacts) -> DbtDeployGate {
    use DbtRequirementStatus::{Met, Skipped, Unmet};
    let promote = f.kind != DbtDeployGateKind::Rollback;
    let redeploy = f.kind == DbtDeployGateKind::Redeploy;
    let want = if promote {
        Want::Request
    } else {
        Want::Rollback
    };
    let mut rs = Vec::new();

    let mut r = req(
        "env_access",
        "Deploy access",
        Met,
        format!("You may deploy to {}.", f.env_name),
    );
    if !f.holds_deploy {
        r.status = Unmet;
        r.summary = "You need the dbt:deploy permission.".into();
    } else if !f.standing.allows(want) {
        r.status = Unmet;
        r.summary = format!("You need deploy access to {}.", f.env_name);
        r.fix = fix(
            "Ask an admin to add you to the environment's access list.",
            action(DbtGateActionKind::None, "Ask for access", None),
        );
    }
    rs.push(r);

    let mut r = req(
        "not_already_deployed",
        "Not already running",
        Met,
        "The environment does not run this release yet.",
    );
    if f.current {
        if redeploy {
            r.status = Skipped;
            r.summary = "This runs the current release again.".into();
        } else {
            r.status = Unmet;
            r.summary = "The environment already runs this release.".into();
        }
    }
    rs.push(r);

    let mut r = req(
        "no_deploy_in_progress",
        "No deployment in progress",
        Met,
        "Nothing else is deploying here.",
    );
    if let Some(o) = &f.open {
        // A rollback replaces a waiting deployment; only a running one stops it.
        if promote || o.status == "deploying" {
            r.status = Unmet;
            r.summary = match o.status.as_str() {
                "deploying" => "Another deployment is running in this environment.".to_string(),
                "pending_approval" => {
                    "Another deployment is waiting for approval in this environment.".to_string()
                }
                _ => "Another deployment is approved and waiting to start in this environment."
                    .to_string(),
            };
        }
    }
    rs.push(r);

    let mut r = req(
        "freeze_window",
        "Freeze window",
        if promote { Met } else { Skipped },
        if promote {
            "Not in a freeze window."
        } else {
            "A rollback ignores freeze windows."
        },
    );
    if promote && f.frozen {
        r.status = Unmet;
        r.summary = "The environment is in a freeze window.".into();
    }
    rs.push(r);

    let backfill = backfill_needs_approval(f.production, f.partitions) && promote;
    let need = required_approvals(f.policy_required, promote, f.production, f.partitions);
    let mut r = req(
        "approvals",
        "Approvals",
        Skipped,
        if promote {
            "No approval is needed."
        } else {
            "A rollback needs no approval."
        },
    );
    if need > 0 {
        // Not a blocker for the request itself: it is "skipped" and says what happens next.
        r.summary = format!(
            "Does not block the request; the deployment then waits for {need} approval(s)."
        );
        r.evidence.need = Some(need);
    }
    rs.push(r);

    let mut r = req(
        "backfill_approval",
        "Backfill approval",
        Skipped,
        "Not a backfill over many partitions in production.",
    );
    if backfill {
        r.status = Met;
        let n = f.partitions.unwrap_or(0);
        let size = if n == UNKNOWN_PARTITIONS {
            "a backfill of unknown size".to_string()
        } else {
            format!("A backfill over {n} partitions")
        };
        r.summary =
            format!("{size} in production needs an approval; the deployment will wait for one.");
    }
    rs.push(r);

    let mut r = req(
        "approver_not_requester",
        "Someone else approves",
        Skipped,
        "No deployment waits for an approval.",
    );
    if let Some(o) = f
        .open
        .as_ref()
        .filter(|o| o.status == "pending_approval" && promote)
    {
        if o.requested_by == Some(f.viewer) {
            r.status = Unmet;
            r.summary = "You requested this deployment, so someone else has to approve it.".into();
        } else {
            r.status = Met;
            r.summary = "Someone else requested it, so you may approve it.".into();
        }
    }
    rs.push(r);

    let mut r = req(
        "release_from_gated_merge",
        "Release from a gated merge",
        Met,
        "The release was built from a merge that passed the gate.",
    );
    if f.out_of_process {
        r.summary = "Warning: this release was not built from a merge that passed the gate.".into();
    }
    rs.push(r);

    if promote && !f.starts_again.is_empty() {
        rs.push(req(
            "history_kept",
            "History of incremental models",
            Met,
            format!(
                "Warning: these start again from empty because full_refresh is set: {}.",
                f.starts_again.join(", ")
            ),
        ));
    }

    let (requirements, ok, next_step) = settle_requirements(rs);
    let why_not = if ok {
        None
    } else {
        next_step.as_ref().map(|n| n.text.clone())
    };
    DbtDeployGate {
        release_id: f.release_id,
        environment_id: f.environment_id,
        kind: f.kind,
        evaluated_at: f.evaluated_at,
        can_deploy: ok,
        next_step,
        requirements,
        viewer: DbtDeployGateViewer {
            can_request: ok,
            why_not,
        },
    }
}

/// Reads the facts of one (release, environment) pair. 404 when either is not in the project.
#[allow(clippy::too_many_arguments)]
pub async fn gather(
    db: &egret_metastore::Db,
    ws: Uuid,
    project: Uuid,
    release: Uuid,
    env: Uuid,
    kind: DbtDeployGateKind,
    partitions: Option<u32>,
    viewer: Uuid,
    holds_deploy: bool,
) -> crate::error::DbtResult<DeployFacts> {
    use crate::env_access::internal;
    use egret_core::http::ApiError;
    let nf = |what: &str| ApiError::from(egret_core::Error::NotFound(what.into()));
    let out_of_process: bool = sqlx::query_scalar(
        "SELECT out_of_process FROM dbt.releases WHERE id = $1 AND project_id = $2",
    )
    .bind(release)
    .bind(project)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?
    .ok_or_else(|| nf("dbt release"))?;
    let row: Option<(String, String, Option<Uuid>, serde_json::Value)> = sqlx::query_as(
        "SELECT e.name, e.deployment_type, e.release_id, e.promotion_policy \
           FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
          WHERE e.id = $1 AND e.project_id = $2 AND p.workspace_id = $3",
    )
    .bind(env)
    .bind(project)
    .bind(ws)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    let (env_name, dtype, current, policy) = row.ok_or_else(|| nf("dbt environment"))?;
    let policy = crate::release_store::parse_policy(policy);
    let open: Option<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT status, requested_by FROM dbt.deployments WHERE environment_id = $1 \
            AND status IN ('pending_approval','approved','deploying') \
          ORDER BY requested_at DESC LIMIT 1",
    )
    .bind(env)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    let standing = crate::env_access::EnvAccessRepo::new(db.clone())
        .standing(ws, env, viewer)
        .await?;
    let manifest: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT m.content FROM dbt.release_manifests m \
           JOIN dbt.environments e ON e.id = $2 AND e.wap->>'enabled' = 'true' \
          WHERE m.release_id = $1",
    )
    .bind(release)
    .bind(env)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    let starts_again = manifest
        .and_then(|m| crate::wap_carry::history_nodes(&m).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n.full_refresh)
        .map(|n| n.name)
        .collect();
    let now = Utc::now();
    Ok(DeployFacts {
        release_id: release,
        environment_id: env,
        kind,
        evaluated_at: now,
        env_name,
        production: dtype == "production",
        holds_deploy,
        standing,
        policy_required: policy.required_approvals,
        frozen: crate::release_store::in_freeze(&policy, now),
        open: open.map(|(status, requested_by)| OpenFact {
            status,
            requested_by,
        }),
        current: current == Some(release),
        out_of_process,
        partitions,
        viewer,
        starts_again,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> DeployFacts {
        DeployFacts {
            release_id: Uuid::from_u128(1),
            environment_id: Uuid::from_u128(2),
            kind: DbtDeployGateKind::Promote,
            evaluated_at: Utc::now(),
            env_name: "prod".into(),
            production: true,
            holds_deploy: true,
            standing: Standing::default(),
            policy_required: 0,
            frozen: false,
            open: None,
            current: false,
            out_of_process: false,
            partitions: None,
            viewer: Uuid::from_u128(9),
            starts_again: Vec::new(),
        }
    }
    fn st(g: &DbtDeployGate, id: &str) -> DbtRequirementStatus {
        g.requirements.iter().find(|r| r.id == id).unwrap().status
    }

    #[test]
    fn a_plain_promotion_is_deployable() {
        let g = evaluate_deploy_gate(&facts());
        assert!(g.can_deploy, "{:?}", g.next_step);
        assert!(g.next_step.is_none());
    }

    #[test]
    fn a_restricted_environment_needs_a_row_with_the_flag() {
        let mut f = facts();
        f.standing = Standing {
            rows: 1,
            request: false,
            approve: true,
            rollback: true,
        };
        let g = evaluate_deploy_gate(&f);
        assert!(!g.can_deploy);
        assert_eq!(st(&g, "env_access"), DbtRequirementStatus::Unmet);
        assert_eq!(g.requirements[0].id, "env_access", "unmet first");
        // A rollback asks for another flag.
        f.kind = DbtDeployGateKind::Rollback;
        assert!(evaluate_deploy_gate(&f).can_deploy);
    }

    #[test]
    fn every_requirement_says_what_is_true_in_each_state() {
        let all = |f: &DeployFacts| {
            evaluate_deploy_gate(f)
                .requirements
                .into_iter()
                .map(|r| (r.id, r.status, r.summary))
                .collect::<Vec<_>>()
        };
        let say = |f: &DeployFacts, id: &str| {
            all(f)
                .into_iter()
                .find(|r| r.0 == id)
                .unwrap_or_else(|| panic!("{id}"))
        };
        let mut f = facts();
        // Met: the environment runs something else. Unmet: it runs this very release.
        let (_, st, text) = say(&f, "not_already_deployed");
        assert_eq!(st, DbtRequirementStatus::Met);
        assert_eq!(text, "The environment does not run this release yet.");
        f.current = true;
        let (_, st, text) = say(&f, "not_already_deployed");
        assert_eq!(st, DbtRequirementStatus::Unmet);
        assert_eq!(text, "The environment already runs this release.");
        f.current = false;
        // A met requirement never reads as a refusal and an unmet one never as a pass.
        for status in ["deploying", "pending_approval", "approved"] {
            f.open = Some(OpenFact {
                status: status.into(),
                requested_by: None,
            });
            let (_, st, text) = say(&f, "no_deploy_in_progress");
            assert_eq!(st, DbtRequirementStatus::Unmet, "{status}");
            assert!(text.starts_with("Another deployment is"), "{text}");
            assert!(!text.contains("is deploying in"), "{text}");
        }
        f.open = Some(OpenFact {
            status: "pending_approval".into(),
            requested_by: Some(f.viewer),
        });
        f.kind = DbtDeployGateKind::Promote;
        f.open = None;
        f.policy_required = 1;
        let (_, st, text) = say(&f, "approvals");
        assert_eq!(st, DbtRequirementStatus::Skipped, "{text}");
        assert!(text.contains("then waits for 1 approval"), "{text}");
    }

    #[test]
    fn partitions_are_counted_by_the_server_and_an_unknown_count_fails_closed() {
        use chrono::NaiveDate as D;
        let d = |m, day| D::from_ymd_opt(2026, m, day).unwrap();
        assert_eq!(count_partitions(None, None), Ok(None));
        assert_eq!(
            count_partitions(None, Some((d(1, 1), d(1, 1)))),
            Ok(Some(1))
        );
        assert_eq!(
            count_partitions(None, Some((d(1, 1), d(1, 31)))),
            Ok(Some(31))
        );
        // The client's number does not count when a range is there.
        assert_eq!(
            count_partitions(Some(1), Some((d(1, 1), d(1, 31)))),
            Ok(Some(31))
        );
        // A number alone cannot be checked: many.
        assert_eq!(
            count_partitions(Some(1), None),
            Ok(Some(UNKNOWN_PARTITIONS))
        );
        assert!(count_partitions(None, Some((d(2, 1), d(1, 1)))).is_err());
        assert!(backfill_needs_approval(true, Some(UNKNOWN_PARTITIONS)));
        let mut f = facts();
        f.partitions = Some(UNKNOWN_PARTITIONS);
        let g = evaluate_deploy_gate(&f);
        let r = g
            .requirements
            .iter()
            .find(|r| r.id == "backfill_approval")
            .unwrap();
        assert!(r.summary.contains("unknown size"), "{}", r.summary);
    }

    #[test]
    fn a_production_backfill_over_many_partitions_needs_an_approval_even_at_zero() {
        assert_eq!(required_approvals(0, true, true, Some(2)), 1);
        assert_eq!(required_approvals(2, true, true, Some(30)), 2);
        assert_eq!(required_approvals(0, true, true, Some(1)), 0);
        assert_eq!(required_approvals(0, true, false, Some(30)), 0, "not prod");
        assert_eq!(required_approvals(0, false, true, Some(30)), 0, "rollback");
        let mut f = facts();
        f.partitions = Some(30);
        let g = evaluate_deploy_gate(&f);
        assert_eq!(st(&g, "backfill_approval"), DbtRequirementStatus::Met);
        assert_eq!(
            g.requirements
                .iter()
                .find(|r| r.id == "approvals")
                .unwrap()
                .evidence
                .need,
            Some(1)
        );
        f.production = false;
        assert_eq!(
            st(&evaluate_deploy_gate(&f), "backfill_approval"),
            DbtRequirementStatus::Skipped
        );
    }

    #[test]
    fn freeze_and_a_running_deployment_block_a_promotion_not_a_rollback() {
        let mut f = facts();
        f.frozen = true;
        f.open = Some(OpenFact {
            status: "pending_approval".into(),
            requested_by: None,
        });
        let g = evaluate_deploy_gate(&f);
        assert_eq!(st(&g, "freeze_window"), DbtRequirementStatus::Unmet);
        assert_eq!(st(&g, "no_deploy_in_progress"), DbtRequirementStatus::Unmet);
        f.kind = DbtDeployGateKind::Rollback;
        let g = evaluate_deploy_gate(&f);
        assert!(g.can_deploy, "{:?}", g.next_step);
        f.open.as_mut().unwrap().status = "deploying".into();
        assert!(!evaluate_deploy_gate(&f).can_deploy);
    }

    #[test]
    fn a_redeploy_is_a_promotion_that_may_rerun_the_current_release() {
        let mut f = facts();
        f.kind = DbtDeployGateKind::Redeploy;
        f.current = true;
        let g = evaluate_deploy_gate(&f);
        assert!(g.can_deploy, "{:?}", g.next_step);
        let r = g
            .requirements
            .iter()
            .find(|r| r.id == "not_already_deployed")
            .unwrap();
        assert_eq!(r.status, DbtRequirementStatus::Skipped);
        assert_eq!(r.summary, "This runs the current release again.");
        f.frozen = true;
        assert!(!evaluate_deploy_gate(&f).can_deploy, "a freeze blocks it");
        f.frozen = false;
        f.open = Some(OpenFact {
            status: "deploying".into(),
            requested_by: None,
        });
        assert!(!evaluate_deploy_gate(&f).can_deploy, "one open deployment");
        f.open = None;
        f.policy_required = 2;
        let g = evaluate_deploy_gate(&f);
        assert_eq!(
            g.requirements
                .iter()
                .find(|r| r.id == "approvals")
                .unwrap()
                .evidence
                .need,
            Some(2)
        );
    }

    #[test]
    fn models_that_start_again_are_named_before_approval() {
        let mut f = facts();
        let named = |f: &DeployFacts| {
            evaluate_deploy_gate(f)
                .requirements
                .into_iter()
                .find(|r| r.id == "history_kept")
        };
        assert!(named(&f).is_none());
        f.starts_again = vec!["events".into(), "orders".into()];
        let r = named(&f).unwrap();
        assert!(r.summary.ends_with("events, orders."), "{}", r.summary);
        assert!(evaluate_deploy_gate(&f).can_deploy, "information only");
        f.kind = DbtDeployGateKind::Rollback;
        assert!(named(&f).is_none(), "a rollback builds nothing");
    }

    #[test]
    fn the_requester_cannot_be_the_approver() {
        let mut f = facts();
        f.open = Some(OpenFact {
            status: "pending_approval".into(),
            requested_by: Some(f.viewer),
        });
        let g = evaluate_deploy_gate(&f);
        assert_eq!(
            st(&g, "approver_not_requester"),
            DbtRequirementStatus::Unmet
        );
    }
}
