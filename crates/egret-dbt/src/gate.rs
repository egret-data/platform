//! The merge gate: a pure function from `GateInput` to the `DbtMergeGate` shown to the person and
//! stored in the timeline. No database, no host, no clock: the caller gathers the facts, so the
//! same input always gives the same answer and a snapshot can be replayed.

use crate::policy::{any_match, glob_match};
use chrono::{DateTime, Utc};
use egret_dbt_api::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrFacts {
    pub status: String,
    pub draft: bool,
    /// `None` while the host has not computed it yet.
    pub mergeable: Option<bool>,
    pub head_sha: String,
    pub author_user: Option<Uuid>,
    /// Why the host refuses the merge (branch protection), when it said so.
    pub host_block: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewFact {
    /// `approve`, `changes_requested` or `comment`.
    pub verdict: String,
    /// On the current head and not dismissed.
    pub counted: bool,
    pub reviewer: Option<DbtUserRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckFact {
    pub name: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CiFacts {
    pub run_id: Uuid,
    pub status: String,
    pub checks: Vec<CheckFact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyFacts {
    pub effective: DbtProjectPolicyDoc,
    pub floor: DbtPolicyFloor,
    pub source: DbtPolicySource,
    pub source_sha: Option<String>,
    pub errors: Vec<String>,
    pub floor_applied: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignFact {
    pub path: String,
    pub status: Option<String>,
}

/// The design the change request links, read live (not part of any snapshot).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkedDesign {
    pub name: String,
    pub title: String,
    /// `draft`, `in_review`, `approved` or `rejected`.
    pub state: String,
    pub approved_revision: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewerFacts {
    pub can_review: bool,
    pub can_merge: bool,
    pub holds_override: bool,
    pub is_author: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerLabel {
    pub user: DbtUserRef,
    pub login: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateInput {
    pub head_sha: String,
    pub evaluated_at: DateTime<Utc>,
    pub cr: CrFacts,
    pub reviews: Vec<ReviewFact>,
    pub ci: Option<CiFacts>,
    /// Changed paths; `None` when they were not fetched (the policy did not need them).
    pub files: Option<Vec<String>>,
    pub classification: DbtCrClassification,
    pub policy: PolicyFacts,
    /// The users behind each `policy.effective.owners` rule, same order.
    pub owners: Vec<Vec<Uuid>>,
    pub project_owner_users: Vec<Uuid>,
    /// Display name and host login of each `user:<uuid>` owner spec, by spec.
    #[serde(default)]
    pub owner_labels: std::collections::BTreeMap<String, OwnerLabel>,
    pub design: Vec<DesignFact>,
    /// The linked design (`design_gate.require: approved`); `None` when nothing is linked.
    #[serde(default)]
    pub linked_design: Option<LinkedDesign>,
    pub viewer: ViewerFacts,
}

impl GateInput {
    pub fn effective_class(&self) -> DbtChangeClass {
        self.classification
            .overridden_to
            .unwrap_or(self.classification.class)
    }
    fn raised(&self) -> bool {
        self.effective_class() != DbtChangeClass::Minor
    }
}

pub(crate) fn action(
    kind: DbtGateActionKind,
    label: &str,
    target: Option<String>,
) -> DbtGateAction {
    DbtGateAction {
        kind,
        label: label.into(),
        target,
    }
}

pub(crate) fn fix(text: &str, a: DbtGateAction) -> Option<DbtGateFix> {
    Some(DbtGateFix {
        text: text.into(),
        action: a,
    })
}

pub(crate) fn req(
    id: &str,
    title: &str,
    status: DbtRequirementStatus,
    summary: impl Into<String>,
) -> DbtGateRequirement {
    DbtGateRequirement {
        id: id.into(),
        title: title.into(),
        status,
        summary: summary.into(),
        fix: None,
        waiting_on: vec![],
        evidence: DbtGateEvidence {
            have: None,
            need: None,
            from: vec![],
            check: None,
        },
    }
}

/// The file that holds the project's policy: it is always protected, whatever `protected_paths`
/// says, because it decides which macros a pipeline may run.
const POLICY_FILE: &str = "egret.yml";

/// Whether a changed file needs a project owner: a protected path, or the policy file itself.
fn is_protected(protected_paths: &[String], file: &str) -> bool {
    file == POLICY_FILE || any_match(protected_paths, file)
}

/// What the merge gate and the deploy gate share: the fixed order (`unmet` and `blocked` first,
/// stable inside a group), whether everything is met or skipped, and the first thing to do.
pub(crate) fn settle_requirements(
    mut rs: Vec<DbtGateRequirement>,
) -> (Vec<DbtGateRequirement>, bool, Option<DbtGateNextStep>) {
    use DbtRequirementStatus::{Met, Skipped};
    rs.sort_by_key(|r| rank(r.status));
    let ok = rs.iter().all(|r| matches!(r.status, Met | Skipped));
    let next = rs
        .iter()
        .find(|r| !matches!(r.status, Met | Skipped))
        .map(|r| DbtGateNextStep {
            requirement_id: r.id.clone(),
            text: r
                .fix
                .as_ref()
                .map(|f| f.text.clone())
                .unwrap_or_else(|| r.summary.clone()),
        });
    (rs, ok, next)
}

fn rank(s: DbtRequirementStatus) -> u8 {
    match s {
        DbtRequirementStatus::Unmet | DbtRequirementStatus::Blocked => 0,
        DbtRequirementStatus::Pending => 1,
        DbtRequirementStatus::Met | DbtRequirementStatus::Skipped => 2,
    }
}

/// Distinct approvers who count: on the current head, not dismissed, not the author.
fn approvers(reviews: &[ReviewFact], author: Option<Uuid>) -> Vec<&DbtUserRef> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for r in reviews {
        if !r.counted || r.verdict != "approve" {
            continue;
        }
        let Some(u) = &r.reviewer else { continue };
        if Some(u.id) == author || !seen.insert(u.id) {
            continue;
        }
        out.push(u);
    }
    out
}

/// What the review rules of a pull request are decided from: the part of [`GateInput`] that the
/// pull request list can also load for many pull requests at once.
pub(crate) struct ReviewInputs<'a> {
    pub(crate) policy: &'a DbtProjectPolicyDoc,
    /// The change class is not `minor`.
    pub(crate) raised: bool,
    /// The class is `unknown` and nobody raised it.
    pub(crate) unclassified: bool,
    pub(crate) reviews: &'a [ReviewFact],
    pub(crate) author_user: Option<Uuid>,
    pub(crate) files: Option<&'a [String]>,
    pub(crate) owners: &'a [Vec<Uuid>],
    pub(crate) project_owner_users: &'a [Uuid],
    pub(crate) owner_labels: &'a std::collections::BTreeMap<String, OwnerLabel>,
}

/// The requirements that reviews settle: `approvals`, `no_changes_requested`, `owners:*`.
pub(crate) fn review_requirements(i: &ReviewInputs) -> Vec<DbtGateRequirement> {
    use DbtRequirementStatus::*;
    let p = i.policy;
    let mut rs: Vec<DbtGateRequirement> = Vec::new();

    // approvals
    let need = if i.raised {
        p.review
            .model_extending
            .required_approvals
            .max(p.review.required_approvals)
    } else {
        p.review.required_approvals
    };
    let have_users = approvers(i.reviews, i.author_user);
    let have = i32::try_from(have_users.len()).unwrap_or(i32::MAX);
    let mut r = req(
        "approvals",
        "Approvals",
        if have >= need { Met } else { Unmet },
        if i.unclassified {
            // `unknown` is treated as model-extending (the safe side); say so.
            format!(
                "{have} of {need} approvals. The change is not classified yet (the plan is not \
                 ready), so the rule for model-extending changes applies."
            )
        } else {
            format!("{have} of {need} approvals.")
        },
    );
    r.evidence.have = Some(have);
    r.evidence.need = Some(need);
    r.evidence.from = have_users.iter().map(|u| (*u).clone()).collect();
    if have < need {
        r.fix = fix(
            "Ask a teammate who did not write the change to review it.",
            action(DbtGateActionKind::RequestReview, "Request review", None),
        );
    }
    rs.push(r);

    // no_changes_requested
    let blockers: Vec<&DbtUserRef> = i
        .reviews
        .iter()
        .filter(|r| r.counted && r.verdict == "changes_requested")
        .filter_map(|r| r.reviewer.as_ref())
        .collect();
    let mut r = req(
        "no_changes_requested",
        "No open change requests",
        Met,
        "Nobody asked for changes.",
    );
    if !blockers.is_empty() {
        r.status = Unmet;
        r.summary = "A reviewer asked for changes.".into();
        r.evidence.from = blockers.iter().map(|u| (*u).clone()).collect();
        r.fix = fix(
            "Address the comments, then ask the reviewer to approve or dismiss.",
            action(DbtGateActionKind::RequestReview, "Request review", None),
        );
    }
    rs.push(r);

    // owners (path rules)
    let approver_ids: BTreeSet<Uuid> = have_users.iter().map(|u| u.id).collect();
    for (n, rule) in p.owners.iter().enumerate() {
        let label = rule.paths.first().cloned().unwrap_or_default();
        let id = format!("owners:{label}");
        let title = format!("Owners of {label}");
        let Some(files) = i.files else {
            rs.push(req(
                &id,
                &title,
                Pending,
                "The changed files are not loaded yet.",
            ));
            continue;
        };
        let hit = files.iter().any(|f| any_match(&rule.paths, f));
        if !hit {
            rs.push(req(
                &id,
                &title,
                Skipped,
                "No file under these paths changed.",
            ));
            continue;
        }
        let users = i.owners.get(n).cloned().unwrap_or_default();
        let got = i32::try_from(users.iter().filter(|u| approver_ids.contains(u)).count())
            .unwrap_or(i32::MAX);
        let mut r = req(
            &id,
            &title,
            if got >= rule.approvals { Met } else { Unmet },
            format!("{got} of {} owner approvals.", rule.approvals),
        );
        r.evidence.have = Some(got);
        r.evidence.need = Some(rule.approvals);
        if got < rule.approvals {
            r.waiting_on = rule
                .owners
                .iter()
                .map(|o| owner_ref(o, i.owner_labels))
                .collect();
            r.fix = fix(
                "An owner of these paths needs to approve.",
                action(DbtGateActionKind::RequestReview, "Request review", None),
            );
        }
        rs.push(r);
    }

    // project owners: protected paths, or a raised class when the policy asks
    let touches_protected = i
        .files
        .is_some_and(|fs| fs.iter().any(|f| is_protected(&p.protected_paths, f)));
    let class_needs = i.raised
        && p.review
            .model_extending
            .require
            .iter()
            .any(|x| x == "project_owner");
    if touches_protected || class_needs {
        let got = i32::from(
            i.project_owner_users
                .iter()
                .any(|u| approver_ids.contains(u)),
        );
        let mut r = req(
            "owners:project_owners",
            "Project owners",
            if got >= 1 { Met } else { Unmet },
            if got >= 1 {
                "A project owner approved.".to_string()
            } else if p.project_owners.is_empty() {
                "The policy needs a project owner but names none.".to_string()
            } else {
                "A project owner needs to approve.".to_string()
            },
        );
        r.evidence.have = Some(got);
        r.evidence.need = Some(1);
        if got < 1 {
            r.waiting_on = p
                .project_owners
                .iter()
                .map(|o| owner_ref(o, i.owner_labels))
                .collect();
        }
        rs.push(r);
    } else if i.files.is_none() {
        rs.push(req(
            "owners:project_owners",
            "Project owners",
            Pending,
            "The changed files are not loaded yet.",
        ));
    }

    rs
}

pub fn evaluate_merge_gate(i: &GateInput) -> DbtMergeGate {
    use DbtRequirementStatus::*;
    let p = &i.policy.effective;
    let mut rs: Vec<DbtGateRequirement> = Vec::new();

    // open
    let mut r = req("open", "Pull request is open", Met, "Open.");
    if i.cr.status != "open" {
        r.status = Unmet;
        r.summary = format!("The pull request is {}.", i.cr.status);
    }
    rs.push(r);

    // not_draft
    let mut r = req("not_draft", "Ready for review", Met, "Not a draft.");
    if i.cr.draft {
        r.status = Unmet;
        r.summary = "The pull request is a draft.".into();
        r.fix = fix(
            "Mark it ready for review.",
            action(DbtGateActionKind::Undraft, "Ready for review", None),
        );
    }
    rs.push(r);

    // mergeable
    let mut r = req("mergeable", "No conflicts", Met, "Mergeable.");
    if !p.merge.require_mergeable {
        r.status = Skipped;
        r.summary = "Not required by the policy.".into();
    } else {
        match i.cr.mergeable {
            Some(true) => {}
            Some(false) => {
                r.status = Unmet;
                r.summary = "The branch conflicts with the base.".into();
                r.fix = fix(
                    "Resolve the conflicts.",
                    action(DbtGateActionKind::OpenConflicts, "Open conflicts", None),
                );
            }
            None => {
                r.status = Pending;
                r.summary = "The host has not finished checking for conflicts.".into();
            }
        }
    }
    rs.push(r);

    // fresh_head
    let mut r = req(
        "fresh_head",
        "Up to date",
        Met,
        "The head is the one evaluated.",
    );
    if i.cr.head_sha != i.head_sha {
        r.status = Unmet;
        r.summary = "The branch moved; reload the pull request.".into();
    }
    rs.push(r);

    // checks
    for name in &p.checks.required {
        let id = format!("checks:{name}");
        let title = format!("Check {name}");
        let found =
            i.ci.as_ref()
                .and_then(|c| c.checks.iter().find(|k| &k.name == name).map(|k| (c, k)));
        let mut r;
        match found {
            Some((c, k)) => {
                let (st, sum) = match k.status.as_str() {
                    "passed" => (Met, format!("{name} passed.")),
                    // A custom check that did not run is not a pass.
                    "skipped" if crate::policy::BUILTIN_CHECKS.contains(&name.as_str()) => {
                        (Met, format!("{name} skipped."))
                    }
                    "queued" | "running" => (Pending, format!("{name} is {}.", k.status)),
                    o => (Unmet, format!("{name} {o}.")),
                };
                r = req(&id, &title, st, sum);
                r.evidence.check = Some(DbtGateCheckEvidence {
                    name: name.clone(),
                    status: k.status.clone(),
                    run_id: Some(c.run_id),
                });
                if st == Unmet {
                    r.fix = fix(
                        "Open the check, fix the cause and push, or re-run checks.",
                        action(
                            DbtGateActionKind::OpenCheck,
                            "Open check",
                            Some(name.clone()),
                        ),
                    );
                }
            }
            None => {
                let running =
                    i.ci.as_ref()
                        .is_some_and(|c| c.status == "queued" || c.status == "running");
                if running {
                    r = req(
                        &id,
                        &title,
                        Pending,
                        format!("{name} has not reported yet."),
                    );
                } else {
                    r = req(
                        &id,
                        &title,
                        Unmet,
                        format!("{name} has not run on this head."),
                    );
                    r.fix = fix(
                        "Run CI on this head.",
                        action(DbtGateActionKind::RerunCi, "Re-run checks", None),
                    );
                }
            }
        }
        rs.push(r);
    }

    rs.extend(review_requirements(&ReviewInputs {
        policy: p,
        raised: i.raised(),
        unclassified: i.classification.overridden_to.is_none()
            && i.classification.class == DbtChangeClass::Unknown,
        reviews: &i.reviews,
        author_user: i.cr.author_user,
        files: i.files.as_deref(),
        owners: &i.owners,
        project_owner_users: &i.project_owner_users,
        owner_labels: &i.owner_labels,
    }));

    // design record
    if p.design_gate.enabled {
        let mut r = req(
            "design_record",
            "Design record",
            Met,
            "Not needed for a minor change.",
        );
        if !i.raised() {
            r.status = Skipped;
        } else if p.design_gate.require == "approved" {
            // The linked design is read live, so it never waits for the changed files.
            match &i.linked_design {
                Some(d) if d.state == "approved" => {
                    r.summary = format!(
                        "Design \"{}\" is approved (revision {}).",
                        d.title,
                        d.approved_revision.unwrap_or_default()
                    );
                }
                Some(d) => {
                    r.status = Unmet;
                    r.summary = format!("Design \"{}\" is {}, not approved.", d.title, d.state);
                    r.fix = fix(
                        "Get the design approved.",
                        action(
                            DbtGateActionKind::OpenDesign,
                            "Open the design",
                            Some(d.name.clone()),
                        ),
                    );
                }
                None => {
                    r.status = Unmet;
                    r.summary = "Link an approved design to this pull request.".into();
                    r.fix = fix(
                        "Link an approved design.",
                        action(DbtGateActionKind::LinkDesign, "Link a design", None),
                    );
                }
            }
            // `evidence.have/need` are counts: approved designs linked, out of one.
            r.evidence.have = Some(i32::from(r.status == Met));
            r.evidence.need = Some(1);
        } else if i.files.is_none() {
            r.status = Pending;
            r.summary = "The changed files are not loaded yet.".into();
        } else {
            let changed: Vec<&String> = i
                .files
                .iter()
                .flatten()
                .filter(|f| glob_match(&p.design_gate.path, f))
                .collect();
            let ok = i.design.iter().any(|d| {
                changed.iter().any(|f| **f == d.path)
                    && d.status.as_deref() == Some(p.design_gate.status.as_str())
            });
            if ok {
                r.summary = format!("A design record is {}.", p.design_gate.status);
            } else {
                r.status = Unmet;
                r.summary = format!(
                    "Add or update a design record under {} with status {}.",
                    p.design_gate.path, p.design_gate.status
                );
                r.fix = fix(
                    "Write the design record.",
                    action(
                        DbtGateActionKind::OpenDesignRecord,
                        "Open design records",
                        Some(p.design_gate.path.clone()),
                    ),
                );
            }
        }
        rs.push(r);
    }

    // host protection
    let mut r = req(
        "host_protection",
        "Host rules",
        Met,
        "The host has no objection.",
    );
    if let Some(why) = &i.cr.host_block {
        r.status = Unmet;
        r.summary = why.clone();
    }
    rs.push(r);

    // policy_valid
    let mut r = req("policy_valid", "Policy", Met, "egret.yml is valid.");
    if !i.policy.errors.is_empty() {
        r.status = Blocked;
        r.summary = format!(
            "egret.yml has {} problem(s); the last valid policy stays in force.",
            i.policy.errors.len()
        );
        r.fix = fix(
            "Fix egret.yml on the base branch.",
            action(DbtGateActionKind::OpenPolicy, "Open policy", None),
        );
    } else if i.policy.source == DbtPolicySource::Default {
        r.summary = "No egret.yml yet; the defaults apply.".into();
    }
    rs.push(r);

    let (rs, can_merge, next_step) = settle_requirements(rs);
    let allowed = p.merge.methods.clone();
    let default = allowed.first().copied().unwrap_or(DbtMergeMethod::Squash);
    let why_not = if !i.viewer.can_merge {
        Some("You do not have the right to merge.".to_string())
    } else if !can_merge {
        next_step.as_ref().map(|n| n.text.clone())
    } else {
        None
    };
    DbtMergeGate {
        head_sha: i.head_sha.clone(),
        evaluated_at: i.evaluated_at,
        can_merge,
        classification: i.classification.clone(),
        policy: DbtGatePolicy {
            source: i.policy.source,
            source_sha: i.policy.source_sha.clone(),
            floor_applied: i.policy.floor_applied,
            errors: i.policy.errors.clone(),
        },
        next_step,
        requirements: rs,
        methods: DbtGateMethods { allowed, default },
        viewer: DbtGateViewer {
            can_review: i.viewer.can_review && !i.viewer.is_author,
            can_merge: i.viewer.can_merge && can_merge,
            can_override: i.viewer.holds_override
                && i.policy.floor.allow_override
                && !i.viewer.is_author,
            why_not_merge: why_not,
        },
    }
}

fn owner_ref(
    spec: &str,
    labels: &std::collections::BTreeMap<String, OwnerLabel>,
) -> DbtGateWaitingOn {
    let (kind, v) = spec.split_once(':').unwrap_or(("", spec));
    let l = (kind == "user").then(|| labels.get(spec)).flatten();
    DbtGateWaitingOn {
        user: l.map(|l| l.user.clone()),
        login: l.and_then(|l| l.login.clone()),
        role: (kind == "role").then(|| v.to_string()),
        group: (kind == "group").then(|| v.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{default_floor, default_policy};

    fn u(n: u128) -> DbtUserRef {
        DbtUserRef {
            id: Uuid::from_u128(n),
            display_name: format!("u{n}"),
        }
    }

    fn input() -> GateInput {
        GateInput {
            head_sha: "h1".into(),
            evaluated_at: Utc::now(),
            cr: CrFacts {
                status: "open".into(),
                draft: false,
                mergeable: Some(true),
                head_sha: "h1".into(),
                author_user: Some(Uuid::from_u128(1)),
                host_block: None,
            },
            reviews: vec![ReviewFact {
                verdict: "approve".into(),
                counted: true,
                reviewer: Some(u(2)),
            }],
            ci: Some(CiFacts {
                run_id: Uuid::from_u128(99),
                status: "passed".into(),
                checks: ["parse", "lint", "slim-build", "tests"]
                    .map(|n| CheckFact {
                        name: n.into(),
                        status: "passed".into(),
                    })
                    .into(),
            }),
            files: Some(vec!["models/a.sql".into()]),
            classification: DbtCrClassification {
                class: DbtChangeClass::Minor,
                reasons: vec![],
                computed_for_head: "h1".into(),
                overridden_to: None,
            },
            policy: PolicyFacts {
                effective: default_policy(),
                floor: default_floor(),
                source: DbtPolicySource::EgretYml,
                source_sha: Some("b1".into()),
                errors: vec![],
                floor_applied: false,
            },
            owners: vec![],
            project_owner_users: vec![],
            owner_labels: Default::default(),
            design: vec![],
            linked_design: None,
            viewer: ViewerFacts {
                can_review: true,
                can_merge: true,
                holds_override: false,
                is_author: false,
            },
        }
    }

    fn st(g: &DbtMergeGate, id: &str) -> DbtRequirementStatus {
        g.requirements.iter().find(|r| r.id == id).unwrap().status
    }

    #[test]
    fn a_clean_change_can_merge() {
        let g = evaluate_merge_gate(&input());
        assert!(g.can_merge, "{:?}", g.next_step);
        assert!(g.next_step.is_none());
        assert!(g.viewer.can_merge);
    }

    #[test]
    fn a_running_check_is_pending_not_unmet() {
        let mut i = input();
        i.ci.as_mut().unwrap().checks[3].status = "running".into();
        let g = evaluate_merge_gate(&i);
        assert!(!g.can_merge);
        assert_eq!(st(&g, "checks:tests"), DbtRequirementStatus::Pending);
        assert_eq!(g.next_step.unwrap().requirement_id, "checks:tests");
    }

    #[test]
    fn a_failed_check_is_unmet_and_sorted_first() {
        let mut i = input();
        i.ci.as_mut().unwrap().checks[1].status = "failed".into();
        i.cr.mergeable = None; // pending
        let g = evaluate_merge_gate(&i);
        assert_eq!(g.requirements[0].id, "checks:lint");
        assert_eq!(g.requirements[0].status, DbtRequirementStatus::Unmet);
        assert_eq!(g.requirements[1].id, "mergeable");
        assert_eq!(g.requirements[1].status, DbtRequirementStatus::Pending);
    }

    #[test]
    fn a_required_custom_check_must_pass_and_a_skipped_one_is_not_a_pass() {
        let mut i = input();
        i.policy.effective.checks.required.push("pii-lint".into());
        i.policy.effective.checks.custom.push(DbtCustomCheck {
            name: "pii-lint".into(),
            run: "sh pii.sh".into(),
            timeout_s: 60,
            needs_engine: false,
        });
        // Not reported yet in a finished run: unmet.
        let g = evaluate_merge_gate(&i);
        assert_eq!(st(&g, "checks:pii-lint"), DbtRequirementStatus::Unmet);
        for (status, want) in [
            ("passed", DbtRequirementStatus::Met),
            ("running", DbtRequirementStatus::Pending),
            ("skipped", DbtRequirementStatus::Unmet),
            ("failed", DbtRequirementStatus::Unmet),
        ] {
            let mut j = i.clone();
            j.ci.as_mut().unwrap().checks.push(CheckFact {
                name: "pii-lint".into(),
                status: status.into(),
            });
            assert_eq!(
                st(&evaluate_merge_gate(&j), "checks:pii-lint"),
                want,
                "{status}"
            );
        }
        // A built-in skip (no baseline) still counts as met.
        let mut j = input();
        j.ci.as_mut().unwrap().checks[3].status = "skipped".into();
        assert_eq!(
            st(&evaluate_merge_gate(&j), "checks:slim-build"),
            DbtRequirementStatus::Met
        );
    }

    #[test]
    fn missing_ci_asks_for_a_run() {
        let mut i = input();
        i.ci = None;
        let g = evaluate_merge_gate(&i);
        let r = g
            .requirements
            .iter()
            .find(|r| r.id == "checks:parse")
            .unwrap();
        assert_eq!(r.status, DbtRequirementStatus::Unmet);
        assert_eq!(
            r.fix.as_ref().unwrap().action.kind,
            DbtGateActionKind::RerunCi
        );
    }

    #[test]
    fn the_author_never_approves_their_own_change() {
        let mut i = input();
        i.reviews[0].reviewer = Some(u(1));
        let g = evaluate_merge_gate(&i);
        assert_eq!(st(&g, "approvals"), DbtRequirementStatus::Unmet);
        // two reviews from the same person count once
        let mut i = input();
        i.policy.effective.review.required_approvals = 2;
        i.reviews.push(i.reviews[0].clone());
        let g = evaluate_merge_gate(&i);
        assert_eq!(
            g.requirements
                .iter()
                .find(|r| r.id == "approvals")
                .unwrap()
                .evidence
                .have,
            Some(1)
        );
    }

    #[test]
    fn a_stale_review_does_not_count() {
        let mut i = input();
        i.reviews[0].counted = false;
        assert_eq!(
            st(&evaluate_merge_gate(&i), "approvals"),
            DbtRequirementStatus::Unmet
        );
    }

    #[test]
    fn an_unclassified_change_says_why_it_needs_the_stricter_approvals() {
        let said = |i: &GateInput| {
            evaluate_merge_gate(i)
                .requirements
                .into_iter()
                .find(|r| r.id == "approvals")
                .unwrap()
                .summary
        };
        let mut i = input();
        i.classification.class = DbtChangeClass::Unknown;
        let t = said(&i);
        assert!(t.contains(" of 2 approvals"), "{t}");
        assert!(t.contains("not classified yet"), "{t}");
        // Classified, the reason is not repeated.
        i.classification.class = DbtChangeClass::Minor;
        assert!(!said(&i).contains("classified"), "{}", said(&i));
        // A person raising an unknown change names the class, not a missing plan.
        i.classification.class = DbtChangeClass::Unknown;
        i.classification.overridden_to = Some(DbtChangeClass::ModelExtending);
        assert!(!said(&i).contains("not classified yet"), "{}", said(&i));
    }

    #[test]
    fn a_model_extending_change_needs_more_and_unknown_counts_as_raised() {
        let mut i = input();
        i.classification.class = DbtChangeClass::ModelExtending;
        assert_eq!(
            st(&evaluate_merge_gate(&i), "approvals"),
            DbtRequirementStatus::Unmet
        );
        i.classification.class = DbtChangeClass::Minor;
        i.classification.overridden_to = Some(DbtChangeClass::ModelExtending);
        assert_eq!(
            st(&evaluate_merge_gate(&i), "approvals"),
            DbtRequirementStatus::Unmet
        );
        i.reviews.push(ReviewFact {
            verdict: "approve".into(),
            counted: true,
            reviewer: Some(u(3)),
        });
        assert_eq!(
            st(&evaluate_merge_gate(&i), "approvals"),
            DbtRequirementStatus::Met
        );
    }

    #[test]
    fn changes_requested_blocks() {
        let mut i = input();
        i.reviews.push(ReviewFact {
            verdict: "changes_requested".into(),
            counted: true,
            reviewer: Some(u(3)),
        });
        let g = evaluate_merge_gate(&i);
        assert_eq!(st(&g, "no_changes_requested"), DbtRequirementStatus::Unmet);
    }

    #[test]
    fn path_owners_apply_only_to_touched_paths() {
        let mut i = input();
        i.policy.effective.owners = vec![DbtOwnerRule {
            paths: vec!["models/finance/**".into()],
            owners: vec!["group:fin".into()],
            approvals: 1,
        }];
        i.owners = vec![vec![Uuid::from_u128(7)]];
        let g = evaluate_merge_gate(&i);
        assert_eq!(
            st(&g, "owners:models/finance/**"),
            DbtRequirementStatus::Skipped
        );
        i.files = Some(vec!["models/finance/x.sql".into()]);
        let g = evaluate_merge_gate(&i);
        assert_eq!(
            st(&g, "owners:models/finance/**"),
            DbtRequirementStatus::Unmet
        );
        assert!(!g.can_merge);
        i.reviews.push(ReviewFact {
            verdict: "approve".into(),
            counted: true,
            reviewer: Some(u(7)),
        });
        assert!(evaluate_merge_gate(&i).can_merge);
        i.files = None;
        assert_eq!(
            st(&evaluate_merge_gate(&i), "owners:models/finance/**"),
            DbtRequirementStatus::Pending
        );
    }

    /// QA M2: `egret.yml` holds the run_operations allowlist, so a change to it needs a project
    /// owner even when the policy lists no protected path (the default).
    #[test]
    fn egret_yml_is_protected_even_with_no_protected_paths() {
        let mut i = input();
        assert!(i.policy.effective.protected_paths.is_empty());
        i.policy.effective.project_owners = vec!["group:dp".into()];
        i.files = Some(vec!["egret.yml".into()]);
        i.project_owner_users = vec![Uuid::from_u128(5)];
        assert_eq!(
            st(&evaluate_merge_gate(&i), "owners:project_owners"),
            DbtRequirementStatus::Unmet
        );
        // Pending until the files are known, as for any protected path.
        i.files = None;
        assert_eq!(
            st(&evaluate_merge_gate(&i), "owners:project_owners"),
            DbtRequirementStatus::Pending
        );
        // Other files, even one that ends like it, do not ask for an owner.
        for f in [
            "models/egret.yml",
            "egret.yml.bak",
            "egret.yaml",
            "docs/egret.yml",
        ] {
            i.files = Some(vec![f.into()]);
            assert!(
                !evaluate_merge_gate(&i)
                    .requirements
                    .iter()
                    .any(|r| r.id == "owners:project_owners"),
                "{f}"
            );
        }
        // A policy that names its own protected paths keeps egret.yml protected.
        i.policy.effective.protected_paths = vec!["pipelines/**".into()];
        i.files = Some(vec!["egret.yml".into()]);
        assert_eq!(
            st(&evaluate_merge_gate(&i), "owners:project_owners"),
            DbtRequirementStatus::Unmet
        );
    }

    #[test]
    fn protected_paths_need_a_project_owner() {
        let mut i = input();
        i.policy.effective.protected_paths = vec!["egret.yml".into()];
        i.policy.effective.project_owners = vec!["group:dp".into()];
        i.files = Some(vec!["egret.yml".into()]);
        i.project_owner_users = vec![Uuid::from_u128(5)];
        assert_eq!(
            st(&evaluate_merge_gate(&i), "owners:project_owners"),
            DbtRequirementStatus::Unmet
        );
        i.reviews.push(ReviewFact {
            verdict: "approve".into(),
            counted: true,
            reviewer: Some(u(5)),
        });
        assert_eq!(
            st(&evaluate_merge_gate(&i), "owners:project_owners"),
            DbtRequirementStatus::Met
        );
    }

    #[test]
    fn the_design_gate_needs_an_approved_record_for_a_raised_change() {
        let mut i = input();
        i.policy.effective.design_gate.enabled = true;
        assert_eq!(
            st(&evaluate_merge_gate(&i), "design_record"),
            DbtRequirementStatus::Skipped
        );
        i.classification.class = DbtChangeClass::Unknown;
        i.files = Some(vec!["models/a.sql".into()]);
        assert_eq!(
            st(&evaluate_merge_gate(&i), "design_record"),
            DbtRequirementStatus::Unmet
        );
        i.files = Some(vec!["models/a.sql".into(), "docs/designs/a.md".into()]);
        i.design = vec![DesignFact {
            path: "docs/designs/a.md".into(),
            status: Some("draft".into()),
        }];
        assert_eq!(
            st(&evaluate_merge_gate(&i), "design_record"),
            DbtRequirementStatus::Unmet
        );
        i.design[0].status = Some("approved".into());
        assert_eq!(
            st(&evaluate_merge_gate(&i), "design_record"),
            DbtRequirementStatus::Met
        );
    }

    fn approved_gate() -> GateInput {
        let mut i = input();
        i.policy.effective.design_gate.enabled = true;
        i.policy.effective.design_gate.require = "approved".into();
        i.classification.class = DbtChangeClass::Unknown;
        i
    }

    fn linked(state: &str) -> Option<LinkedDesign> {
        Some(LinkedDesign {
            name: "sales".into(),
            title: "Sales".into(),
            state: state.into(),
            approved_revision: (state == "approved").then_some(3),
        })
    }

    fn requirement<'a>(g: &'a DbtMergeGate, id: &str) -> &'a DbtGateRequirement {
        g.requirements.iter().find(|r| r.id == id).expect(id)
    }

    #[test]
    fn require_approved_reads_the_linked_design_and_never_waits_for_files() {
        // Minor change: skipped, whatever is linked.
        let mut i = approved_gate();
        i.classification.class = DbtChangeClass::Minor;
        assert_eq!(
            st(&evaluate_merge_gate(&i), "design_record"),
            DbtRequirementStatus::Skipped
        );
        // Nothing linked: unmet, with the link action; files not loaded changes nothing.
        let mut i = approved_gate();
        i.files = None;
        let g = evaluate_merge_gate(&i);
        let r = requirement(&g, "design_record");
        assert_eq!(r.status, DbtRequirementStatus::Unmet);
        assert_eq!(r.summary, "Link an approved design to this pull request.");
        let a = &r.fix.as_ref().unwrap().action;
        assert_eq!(a.kind, DbtGateActionKind::LinkDesign);
        assert_eq!(a.target, None);
        // Linked but not approved.
        for state in ["draft", "in_review", "rejected"] {
            let mut i = approved_gate();
            i.files = None;
            i.linked_design = linked(state);
            let g = evaluate_merge_gate(&i);
            let r = requirement(&g, "design_record");
            assert_eq!(r.status, DbtRequirementStatus::Unmet, "{state}");
            assert_eq!(
                r.summary,
                format!("Design \"Sales\" is {state}, not approved.")
            );
            let a = &r.fix.as_ref().unwrap().action;
            assert_eq!(a.kind, DbtGateActionKind::OpenDesign);
            assert_eq!(a.target.as_deref(), Some("sales"));
        }
        // Approved: met, even when the head moved or the files are not loaded.
        let mut i = approved_gate();
        i.files = None;
        i.linked_design = linked("approved");
        let g = evaluate_merge_gate(&i);
        let r = requirement(&g, "design_record");
        assert_eq!(r.status, DbtRequirementStatus::Met);
        assert_eq!(r.summary, "Design \"Sales\" is approved (revision 3).");
    }

    #[test]
    fn require_changed_ignores_a_linked_design() {
        let mut i = approved_gate();
        i.policy.effective.design_gate.require = "changed".into();
        i.linked_design = linked("approved");
        assert_eq!(
            st(&evaluate_merge_gate(&i), "design_record"),
            DbtRequirementStatus::Unmet
        );
    }

    #[test]
    fn an_invalid_policy_blocks_and_a_moved_head_is_unmet() {
        let mut i = input();
        i.policy.errors = vec!["bad".into()];
        let g = evaluate_merge_gate(&i);
        assert_eq!(st(&g, "policy_valid"), DbtRequirementStatus::Blocked);
        assert!(!g.can_merge);
        let mut i = input();
        i.cr.head_sha = "h2".into();
        assert_eq!(
            st(&evaluate_merge_gate(&i), "fresh_head"),
            DbtRequirementStatus::Unmet
        );
    }

    #[test]
    fn host_block_draft_and_closed_are_unmet() {
        let mut i = input();
        i.cr.host_block = Some("required status check".into());
        i.cr.draft = true;
        i.cr.status = "merged".into();
        let g = evaluate_merge_gate(&i);
        for id in ["host_protection", "not_draft", "open"] {
            assert_eq!(st(&g, id), DbtRequirementStatus::Unmet, "{id}");
        }
    }

    #[test]
    fn override_is_offered_only_to_a_holder_when_the_floor_allows_it() {
        let mut i = input();
        i.viewer.holds_override = true;
        assert!(!evaluate_merge_gate(&i).viewer.can_override);
        i.policy.floor.allow_override = true;
        assert!(evaluate_merge_gate(&i).viewer.can_override);
        i.viewer.is_author = true;
        assert!(!evaluate_merge_gate(&i).viewer.can_override);
    }
}
