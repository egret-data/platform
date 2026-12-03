//! Every read the lowering of one enforcement point needs, in one place
//! (governance sub-project 1, Task 4).
//!
//! [`load_ep`] is the head `compile_desired` used to carry inline, moved here
//! verbatim: the same statements, on the caller's connection, in the same
//! order. It returns the profile as an [`EpInput`] plus the store rows the
//! lowering consumes, as stored, and the [`Directory`]
//! [`crate::members::expand_enumerated_principals`] read for them, which each
//! lowering expands its audiences against.
//!
//! The one read [`load_ep`] does NOT make is the bound engines' plugin
//! versions ([`bound_engines`]). Today only a StarRocks profile with at least
//! one classified column reads them, and only after its clearances and
//! enabled hand-written policies; reading them here would add a statement to
//! every other StarRocks compile and move it ahead of those reads. So the
//! [`EpInput`] leaves the loader with `engines` empty and `default_version`
//! `Err(NOT_READ)`, and the clearance-mask fold fills both at the old point.

use std::collections::{BTreeMap, HashMap, HashSet};

use egret_perm::Selector;
use egret_perm::{
    list_engine_grants_for_profile_via, list_grants_for_catalogs_via, list_rules_for_catalogs_via,
    CompileError, EngineGrant, EngineType, Grant, Rule,
};
use egret_perm_ir::audience::Directory;
use egret_perm_ir::ep::{BoundEngine, EpInput, EpKind, Mechanism};
use egret_perm_ir::lower::engine_privileges::Check;
use egret_perm_ir::lower::rules::{needs_tagged_tables, RuleInputs};
use egret_perm_ir::lower::withhold::{
    needs_table_shapes, needs_targets, Gate, GateTarget, TableShape,
};
use egret_perm_ir::statement::{Lowering, ReasonCode, Source};
use egret_policy::{
    catalogs_for_service_via, get_service_by_id_via, service_id_by_name_via,
    tag_assignments_for_service_via, tag_name_for_key_via,
};
use egret_ranger_eval::eval::PluginVersion;

use crate::table_columns::{active_views_batch_via, current_columns_batch_via, TableKey};
use uuid::Uuid;

/// `EpInput::default_version` before [`bound_engines`] has run.
pub(crate) const NOT_READ: &str = "not read";

/// One enforcement point and everything `compile_desired` lowers for it.
pub(crate) struct Loaded {
    /// `engines` is empty and `default_version` is `Err(NOT_READ)` until
    /// [`bound_engines`] fills them (see the module doc).
    pub ep: EpInput,
    pub profile_name: String,
    pub tag_service: Option<String>,
    pub writable: HashMap<String, i64>,
    pub sweep: Vec<i64>,
    pub leaving: crate::table_columns::Leaving,
    pub grants: Vec<Grant>,
    pub rules: Vec<Rule>,
    pub engine_grants: Vec<EngineGrant>,
    /// Who each workspace, role and group referenced by `grants`, `rules` and
    /// `engine_grants` stands for; each lowering expands against it.
    pub directory: Directory,
}

/// Read profile `service_id` (every read against `conn`, so a caller running
/// this inside its own open transaction sees its own uncommitted writes).
/// `None` means `service_id` names something this compiler doesn't target
/// (see [`crate::trigger::engine_type_for`]).
pub(crate) async fn load_ep(
    conn: &mut sqlx::PgConnection,
    service_id: i64,
    missing: crate::members::MissingUsername,
) -> Result<Option<Loaded>, CompileError> {
    let svc = get_service_by_id_via(conn, service_id)
        .await
        .map_err(crate::db_error::from_store)?;
    let Some(engine) = crate::trigger::engine_type_for(&svc.r#type) else {
        return Ok(None);
    };

    let catalogs = catalogs_for_service_via(conn, service_id)
        .await
        .map_err(crate::db_error::from_store)?;
    // Only ever looked up by key, so the map's order is irrelevant.
    let catalog_names: BTreeMap<Uuid, String> =
        catalogs.into_iter().map(|c| (c.id, c.name)).collect();
    // A held rename's leaving coordinates (rename spec C8): emitted, never
    // counted against a ceiling.
    let leaving = crate::table_columns::leaving_via(conn).await?;

    // The services this recompile may write into, by the NAME a compiled body
    // stamps on itself: the profile always, and its tag service when the
    // profile both configures one AND that configured name resolves to a real
    // `policy.authz_services` row. A `tagService` naming nothing is treated
    // exactly like an absent one — the tag plugin polls that service BY NAME
    // (`/service/plugins/policies/download/{service}`, 404 on an unknown
    // name), so a policy filed under a profile that does not exist could not
    // be served to anyone. That lands in the same `MissingTagService` skip the
    // unconfigured case already took, rather than aborting the recompile.
    let mut writable: HashMap<String, i64> = HashMap::new();
    writable.insert(svc.name.clone(), service_id);
    let mut sweep: Vec<i64> = vec![service_id];

    let tag_service: Option<String> = if engine == EngineType::Trino {
        match svc
            .config_jsonb
            .get(egret_policy_api::TAG_SERVICE_CONFIG_KEY)
            .and_then(|v| v.as_str())
        {
            Some(name) => match service_id_by_name_via(conn, name)
                .await
                .map_err(crate::db_error::from_store)?
            {
                Some(tag_id) => {
                    writable.insert(name.to_string(), tag_id);
                    sweep.push(tag_id);
                    Some(name.to_string())
                }
                None => {
                    tracing::warn!(
                        service_id,
                        tag_service = %name,
                        "profile's `tagService` names no policy profile — tag rules cannot \
                         compile for this profile"
                    );
                    None
                }
            },
            None => None,
        }
    } else {
        None
    };

    // Ascending: `apply_diff_in_tx` takes a row lock per swept service and the
    // acquisition order is what turns two overlapping recompiles into a queue
    // instead of a deadlock (see that function).
    sweep.sort_unstable();
    sweep.dedup();

    // Only the model rows this profile can lower: the grants and path rules on
    // the catalogs it reaches, and every tag rule. The lowerings skip a grant
    // or path rule on any other catalog (`lower_grants`, `lower_rules`), so
    // reading them changed nothing but the cost, which grew with the whole
    // installation on every profile's rebuild (SP2b Task 26 follow-up).
    // Principals are expanded below for these rows only, so a compile mints a
    // username only for someone this profile's policies name.
    let reachable: Vec<Uuid> = catalog_names.keys().copied().collect();
    let mut grants = list_grants_for_catalogs_via(conn, &reachable)
        .await
        .map_err(CompileError::from_perm)?;
    // SP5a: each securable's single OWNER is an allow of every privilege on it
    // and below it. It joins the grants here, so it lowers, expands principals
    // and loses to a deny exactly like any other allow (D6).
    grants.extend(
        egret_perm::list_owners_for_catalogs_via(conn, &reachable)
            .await
            .map_err(CompileError::from_perm)?
            .iter()
            .map(egret_perm::owner_grant),
    );
    let rules = list_rules_for_catalogs_via(conn, &reachable)
        .await
        .map_err(CompileError::from_perm)?;
    // D3: read who every `workspace_members` principal — and, since SP4c Task
    // 2b, every `role` principal, and since J-F3 Task 1b every non-`public`
    // `group` principal — stands for BEFORE anything is compiled, so each
    // lowering expands its audiences against the directory and the pure
    // compilers never see one. See `crate::members` for what a
    // member is, what it costs, and why a role name cannot be left for Ranger
    // to resolve.
    // F11: the engine grants of every engine bound to this profile, expanded
    // in the same call so a person named by a grant and an engine grant
    // resolves to one name.
    let engine_grants = list_engine_grants_for_profile_via(conn, service_id)
        .await
        .map_err(CompileError::from_perm)?;
    let directory = crate::members::expand_enumerated_principals(
        conn,
        &grants,
        &rules,
        &engine_grants,
        missing,
    )
    .await?;

    let mut ep = EpInput {
        profile_id: service_id,
        profile_name: svc.name.clone(),
        kind: EpKind {
            engine,
            mechanism: match svc.mechanism.as_str() {
                "opa" => Mechanism::Opa,
                _ => Mechanism::Ranger,
            },
        },
        engines: Vec::new(),
        default_version: Err(NOT_READ.to_string()),
        default_image_level: None,
        classification_channel: tag_service.is_some(),
        catalogs: catalog_names,
    };
    load_image_levels(conn, &mut ep).await?;
    Ok(Some(Loaded {
        ep,
        profile_name: svc.name,
        tag_service,
        writable,
        sweep,
        leaving,
        grants,
        rules,
        engine_grants,
        directory,
    }))
}

/// Read what each of `rules` needs from the classification store, in rule
/// order: for a tag selector, the tag's `tags.name` and — when the matrix
/// expands the rule on this EP ([`needs_tagged_tables`]) — the tables carrying
/// the tag, grouped by [`crate::rules::group_by_table`]. A path selector reads
/// nothing. These are the statements the recompile driver used to make inside
/// its per-rule loop, in the same order; the lowering between them did no
/// I/O, so issuing them all first changes neither the statements nor their
/// order.
///
/// A rule naming a tag that no longer exists is a read result, so its skip is
/// produced here, keyed by rule id for [`egret_perm_ir::lower::rules::lower_rules`]
/// to place in rule order.
pub(crate) async fn load_rule_inputs(
    conn: &mut sqlx::PgConnection,
    ep: &EpInput,
    rules: &[Rule],
) -> Result<(BTreeMap<Uuid, RuleInputs>, BTreeMap<Uuid, Lowering>), CompileError> {
    let mut inputs = BTreeMap::new();
    let mut skips = BTreeMap::new();
    for r in rules {
        let Selector::Tag { key } = &r.selector else {
            continue;
        };
        let Some(name) = tag_name_for_key_via(conn, key)
            .await
            .map_err(crate::db_error::from_store)?
        else {
            // The rule names a tag that no longer exists. Not a compiler
            // defect and not the WorkspaceMembers case either — record and
            // move on rather than aborting the whole service's recompile over
            // one dangling rule.
            let reason = format!("tag key {key:?} has no matching row in `tags`");
            tracing::warn!(
                service_id = ep.profile_id,
                rule_id = %r.id,
                reason = %reason,
                "rule skipped during recompile"
            );
            skips.insert(
                r.id,
                Lowering {
                    source: Source::Rule {
                        rule_id: r.id,
                        rule_name: r.name.clone(),
                    },
                    code: ReasonCode::UnknownClassification,
                    detail: reason,
                },
            );
            continue;
        };
        // StarRocks expands every tag rule; Trino expands a row filter over
        // the tables carrying the tag on columns only (KI-287).
        let tagged = if needs_tagged_tables(ep, r) {
            crate::rules::group_by_table(
                tag_assignments_for_service_via(conn, ep.profile_id, key)
                    .await
                    .map_err(crate::db_error::from_store)?,
            )
            .iter()
            .map(crate::rules::TableTarget::to_tagged)
            .collect()
        } else {
            Vec::new()
        };
        inputs.insert(
            r.id,
            RuleInputs {
                classification_name: Some(name),
                tagged,
            },
        );
    }
    Ok((inputs, skips))
}

/// Check every engine grant of the profile for the lowering
/// ([`egret_perm_ir::lower::engine_privileges::lower_engine_privileges`]),
/// keyed by grant id. Per grant, in grant order, the statements the recompile
/// driver used to make inside its per-grant loop:
///
/// Each grant's grantees are expanded against `dir` as the lowering expands
/// them.
///
/// - a grant whose grantees include nobody is not checked and reads nothing — the
///   lowering skips it before it looks for a check, as the old loop did
///   before it read the target;
/// - an impersonation grant reads its target
///   ([`crate::engine_grants::impersonation_target_ok`]), and one refused
///   there is skipped with that reason and goes no further;
/// - every other check is [`crate::engine_grants::check_engine_grant_for`], which
///   is pure, and an `InvalidEngineGrant` (or `UnexpandedPrincipalKind`) is
///   skipped with the error's text.
///
/// The lowering between those reads did no I/O, so issuing them all first
/// changes neither the statements nor their order on the success path. It
/// runs at the point the old loop ran: after the grant lowering, before the
/// rule reads ([`load_rule_inputs`]).
pub(crate) async fn load_engine_privilege_checks(
    conn: &mut sqlx::PgConnection,
    service_id: i64,
    engine: EngineType,
    grants: &[EngineGrant],
    dir: &Directory,
) -> Result<BTreeMap<Uuid, Check>, CompileError> {
    let mut checks = BTreeMap::new();
    for g in grants {
        let grantees = egret_perm_ir::audience::audience(&g.principals, dir);
        if grantees.include.is_empty() {
            continue;
        }
        let target = match g.target_user_id {
            Some(user_id) => {
                match crate::engine_grants::impersonation_target_ok(conn, service_id, user_id)
                    .await?
                {
                    Ok(username) => Some(username),
                    Err(reason) => {
                        checks.insert(g.id, Check::Skip(reason));
                        continue;
                    }
                }
            }
            None => None,
        };
        let check = match crate::engine_grants::check_engine_grant_for(
            g,
            !grantees.except.is_empty(),
            target.as_deref(),
            engine,
        ) {
            Ok(values) => Check::Ok {
                capability: g.capability.clone(),
                values,
            },
            Err(e @ CompileError::InvalidEngineGrant { .. })
            | Err(e @ CompileError::UnexpandedPrincipalKind { .. }) => Check::Skip(e.to_string()),
            Err(other) => return Err(other),
        };
        checks.insert(g.id, check);
    }
    Ok(checks)
}

/// A `perm.rules` withhold row (SP3c-2) joined to the tag it gates by
/// `tag_key`. A row whose tag no longer exists is dropped by the join — there
/// is no tag left to deny on.
#[derive(sqlx::FromRow)]
struct WithholdRow {
    rule_id: Uuid,
    tag_id: Uuid,
    /// `tags.name`, never `tags.key` (see [`Gate::classification_name`]).
    tag_name: String,
    /// `tags.key` — the STABLE identifier, needed to read the targets:
    /// `tag_assignments_for_service_via` selects assignments by key, the same
    /// lookup [`load_rule_inputs`] does for a tag-selected rule.
    tag_key: String,
}

/// One `classification_policies` row joined to the tag it gates — the FALLBACK
/// source, read only for a clearance whose tag has NO withhold rule yet (see
/// [`load_withhold_inputs`]). A row whose tag no longer exists is dropped by
/// the join.
#[derive(sqlx::FromRow)]
struct GateRow {
    tag_id: Uuid,
    tag_name: String,
    tag_key: String,
    required_roles: Vec<String>,
    required_groups: Vec<Uuid>,
}

/// The role name a `role:<name> holders` managed-group ref stands for, for the
/// log line a cleared-nobody gate emits ([`Gate::required_roles`] is otherwise
/// unused by the lowering). `None` for a plain `required_groups` group ref.
fn role_of_holder_group_ref(r#ref: &str) -> Option<String> {
    r#ref
        .strip_prefix("role:")
        .and_then(|rest| rest.strip_suffix(" holders"))
        .map(str::to_string)
}

/// Read every gated classification for the enforcement point `ep`
/// (`service_id`), as [`egret_perm_ir::lower::withhold::lower_withholds`]
/// consumes them.
///
/// **SP3c-2 Task 5 — the read path is the withhold rules, with a transition
/// fallback.** A clearance now lives as a `perm.rules` `kind='withhold'` row
/// (`selector_kind='tag'`, `tag_key` the gated tag) whose cleared principals are
/// its `perm.rule_exemptions` — each an `include` GROUP ref, resolved uniformly
/// through the member directory: a role's `role:<name> holders` managed group
/// (membership mirrors the role's holders) and a `required_groups` group by its
/// `groups.name` both expand by [`crate::members::group_usernames_by_name`]. The
/// read set is:
///
///   {withhold rules} ∪ {`classification_policies` rows with no withhold rule}
///
/// The second set is the **transition fallback**: a withhold rule exists only
/// for a clearance that has been MIGRATED ([`crate::clearance_migrate`]) or
/// authored after Task 6. A deployment where this code ships before the
/// migration runs, or a clearance authored before Task 6, leaves a
/// `classification_policies` row with no rule; reading ONLY rules would leave it
/// UNENFORCED (fail-open). So a `classification_policies` row whose tag has no
/// withhold rule is read the old way (roles via [`crate::members::role_usernames`],
/// groups via [`crate::members::group_usernames_by_id`]). The `NOT EXISTS` guard
/// never double-counts a tag that has both. **This fallback is dead once every
/// clearance is migrated** (Task 6 makes authoring always create the rule; the
/// migration backfills existing ones), and can then be deleted together with the
/// `classification_policies` read.
///
/// The statements, on `conn`, in order: the withhold rules joined to their tag;
/// their exemptions in one query, expanded by group name (minting a missing
/// username under `MissingUsername::Mint`, 2026-10-18 design R5); the fallback
/// `classification_policies` rows and their role/group expansions; then, per
/// gate (ordered by `tag_id`), the tables carrying its tag on this service when
/// [`needs_targets`] (StarRocks); and when [`needs_table_shapes`] the batched
/// column/view reads. `cleared` is sorted and deduplicated. A clearance naming
/// nobody still compiles a deny (withholds from everybody) — that is what
/// "nobody is cleared" means.
pub(crate) async fn load_withhold_inputs(
    conn: &mut sqlx::PgConnection,
    ep: &EpInput,
    service_id: i64,
    missing: crate::members::MissingUsername,
) -> Result<Vec<Gate>, CompileError> {
    use egret_ranger_eval::resource::fold_identifier as fold;

    // ── Primary: the withhold rules and their group exemptions. ───────────
    let wh_rows: Vec<WithholdRow> = sqlx::query_as(
        "SELECT r.id AS rule_id, t.id AS tag_id, t.name AS tag_name, r.tag_key \
           FROM perm.rules r \
           JOIN tags t ON t.key = r.tag_key \
          WHERE r.kind = 'withhold'::perm.rule_kind \
            AND r.selector_kind = 'tag'::perm.selector_kind \
          ORDER BY t.id",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;

    let rule_ids: Vec<Uuid> = wh_rows.iter().map(|r| r.rule_id).collect();
    let exemption_rows: Vec<(Uuid, String)> = if rule_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT rule_id, ref FROM perm.rule_exemptions \
              WHERE rule_id = ANY($1) \
                AND kind = 'group'::perm.principal_kind \
                AND mode = 'include'::perm.principal_mode",
        )
        .bind(&rule_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(CompileError::from_db)?
    };
    // One query for every distinct exemption group name across all rules.
    let wanted_names: Vec<String> = exemption_rows
        .iter()
        .map(|(_, r)| r.clone())
        .collect::<std::collections::BTreeSet<String>>()
        .into_iter()
        .collect();
    let name_members =
        crate::members::group_usernames_by_name(conn, &wanted_names, missing).await?;
    let mut refs_by_rule: HashMap<Uuid, Vec<String>> = HashMap::new();
    for (rule_id, r#ref) in &exemption_rows {
        refs_by_rule
            .entry(*rule_id)
            .or_default()
            .push(r#ref.clone());
    }

    // ── Fallback: clearances whose tag has no withhold rule yet. ──────────
    let gate_rows: Vec<GateRow> = sqlx::query_as(
        "SELECT cp.tag_id, t.name AS tag_name, t.key AS tag_key, cp.required_roles, \
                cp.required_groups \
           FROM classification_policies cp \
           JOIN tags t ON t.id = cp.tag_id \
          WHERE (cardinality(cp.required_roles) > 0 OR cardinality(cp.required_groups) > 0) \
            AND NOT EXISTS (SELECT 1 FROM perm.rules r \
                             WHERE r.kind = 'withhold'::perm.rule_kind AND r.tag_key = t.key) \
          ORDER BY cp.tag_id",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;

    if wh_rows.is_empty() && gate_rows.is_empty() {
        return Ok(Vec::new());
    }

    let wanted_roles: Vec<String> = gate_rows
        .iter()
        .flat_map(|g| g.required_roles.iter().cloned())
        .collect::<std::collections::BTreeSet<String>>()
        .into_iter()
        .collect();
    let role_members = crate::members::role_usernames(conn, &wanted_roles, missing).await?;
    let wanted_groups: Vec<Uuid> = gate_rows
        .iter()
        .flat_map(|g| g.required_groups.iter().copied())
        .collect::<std::collections::BTreeSet<Uuid>>()
        .into_iter()
        .collect();
    let id_members = crate::members::group_usernames_by_id(conn, &wanted_groups, missing).await?;

    // Build (gate, tag_key) from both sources, then order by tag_id so the
    // lowering sees the gates in the stable order the clearance compile always
    // produced (byte-identity across the read switch).
    let mut gated: Vec<(Gate, String)> = Vec::with_capacity(wh_rows.len() + gate_rows.len());
    for row in wh_rows {
        let refs = refs_by_rule.remove(&row.rule_id).unwrap_or_default();
        let mut cleared: Vec<String> = Vec::new();
        for r#ref in &refs {
            if let Some(names) = name_members.get(r#ref) {
                cleared.extend(names.iter().cloned());
            }
        }
        cleared.sort();
        cleared.dedup();
        let mut required_roles: Vec<String> = refs
            .iter()
            .filter_map(|r| role_of_holder_group_ref(r))
            .collect();
        required_roles.sort();
        required_roles.dedup();
        gated.push((
            Gate {
                classification_id: row.tag_id,
                classification_name: row.tag_name,
                required_roles,
                cleared,
                targets: Vec::new(),
            },
            row.tag_key,
        ));
    }
    for row in gate_rows {
        let mut cleared: Vec<String> = Vec::new();
        for role in &row.required_roles {
            if let Some(names) = role_members.get(role) {
                cleared.extend(names.iter().cloned());
            }
        }
        for group in &row.required_groups {
            if let Some(names) = id_members.get(group) {
                cleared.extend(names.iter().cloned());
            }
        }
        cleared.sort();
        cleared.dedup();
        gated.push((
            Gate {
                classification_id: row.tag_id,
                classification_name: row.tag_name,
                required_roles: row.required_roles,
                cleared,
                targets: Vec::new(),
            },
            row.tag_key,
        ));
    }
    gated.sort_by_key(|g| g.0.classification_id);

    let mut gates: Vec<Gate> = Vec::with_capacity(gated.len());
    // Each gate's targets with their warehouse, which the catalog reads need.
    let mut targets: Vec<Vec<crate::rules::TableTarget>> = Vec::with_capacity(gated.len());
    for (gate, tag_key) in gated {
        let read = if needs_targets(ep) {
            crate::rules::group_by_table(
                tag_assignments_for_service_via(conn, service_id, &tag_key)
                    .await
                    .map_err(crate::db_error::from_store)?,
            )
        } else {
            Vec::new()
        };
        gates.push(gate);
        targets.push(read);
    }
    if !needs_table_shapes(ep, &gates) {
        return Ok(gates);
    }

    type Key = (Uuid, String, String);
    let key_of = |t: &crate::rules::TableTarget| -> Key {
        (t.warehouse_id, fold(&t.schema), fold(&t.table))
    };
    let mut keys: Vec<TableKey> = Vec::new();
    let mut index: HashMap<Key, usize> = HashMap::new();
    for t in targets.iter().flatten().filter(|t| t.table_level) {
        index.entry(key_of(t)).or_insert_with(|| {
            keys.push(TableKey {
                warehouse_id: t.warehouse_id,
                schema: t.schema.clone(),
                table: t.table.clone(),
            });
            keys.len() - 1
        });
    }
    let found = current_columns_batch_via(conn, &keys).await?;
    let missing: Vec<usize> = (0..keys.len()).filter(|&i| found[i].is_none()).collect();
    let missing_keys: Vec<TableKey> = missing.iter().map(|&i| keys[i].clone()).collect();
    let views: HashSet<usize> = missing
        .iter()
        .zip(active_views_batch_via(conn, &missing_keys).await?)
        .filter_map(|(&i, view)| view.then_some(i))
        .collect();
    for (gate, read) in gates.iter_mut().zip(targets) {
        gate.targets = read
            .iter()
            .map(|t| GateTarget {
                table: t.to_tagged(),
                shape: match index.get(&key_of(t)) {
                    Some(&i) => match &found[i] {
                        Some(c) => TableShape::Known {
                            schema: c.schema.clone(),
                            table: c.table.clone(),
                            columns: c.columns.clone(),
                        },
                        None if views.contains(&i) => TableShape::View,
                        None => TableShape::Unknown,
                    },
                    None => TableShape::Unknown,
                },
            })
            .collect();
    }
    Ok(gates)
}

/// Fill the image level the lowering gates on (`ep.engines[..].egret_image_level`
/// and `ep.default_image_level`) BEFORE any rule is lowered or its tagged tables
/// are read: `lower_rules` and `needs_tagged_tables` consult
/// [`EpInput::effective_image_level`], and an unread level is `None`, the most
/// restrictive, which would deny every StarRocks mask and row filter. Only a
/// StarRocks EP is image-gated (the matrix rows for Trino ignore the level), so
/// only it pays the one SELECT. The engines get `version: Err(NOT_READ)`;
/// [`bound_engines`] later replaces them with the full read.
async fn load_image_levels(
    conn: &mut sqlx::PgConnection,
    ep: &mut EpInput,
) -> Result<(), CompileError> {
    if ep.kind.engine != EngineType::StarRocks {
        return Ok(());
    }
    ep.default_image_level = egret_perm::starrocks_egret_image_level(Some(
        egret_perm::DEFAULT_ENGINE_IMAGES.starrocks_fe_image,
    ));
    let rows: Vec<(String, String, serde_json::Value)> = sqlx::query_as(
        "SELECT name, type, spec FROM engine_mgmt.engines \
          WHERE authz_service_id = $1 ORDER BY name",
    )
    .bind(ep.profile_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    ep.engines = rows
        .into_iter()
        .map(|(name, r#type, spec)| BoundEngine {
            name,
            version: Err(NOT_READ.to_string()),
            egret_image_level: egret_perm::starrocks_egret_image_level(
                egret_perm::stored_engine_image(&r#type, &spec).as_deref(),
            ),
        })
        .collect();
    Ok(())
}

/// Fill `ep.engines` (each engine bound to the profile, by name, with the
/// plugin version it runs or why that is unknown) and `ep.default_version`
/// (the plugin of egret's default image for the engine type). One SELECT on
/// `conn`, the one the clearance-mask fold has always made, at the same point
/// (`trigger::fold_clearance_masks`, before
/// `egret_perm_ir::lower::withhold::view_guard_versions` decides the versions).
pub(crate) async fn bound_engines(
    conn: &mut sqlx::PgConnection,
    ep: &mut EpInput,
) -> Result<(), CompileError> {
    let bound: Vec<crate::routes::BoundEngine> = sqlx::query_as(
        "SELECT name, origin, type, ranger_plugin_version, spec FROM engine_mgmt.engines \
          WHERE authz_service_id = $1 ORDER BY name",
    )
    .bind(ep.profile_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    ep.engines = bound
        .iter()
        .map(|e| BoundEngine {
            name: e.name.clone(),
            version: e
                .plugin_version()
                .map(|v| plugin_version_label(v).to_string()),
            egret_image_level: e.egret_image_level(),
        })
        .collect();
    ep.default_image_level = (ep.kind.engine == EngineType::StarRocks)
        .then(|| {
            egret_perm::starrocks_egret_image_level(Some(
                egret_perm::DEFAULT_ENGINE_IMAGES.starrocks_fe_image,
            ))
        })
        .flatten();
    ep.default_version =
        crate::routes::default_image_plugin_version(crate::routes::ranger_engine(ep.kind.engine))
            .map(|v| plugin_version_label(v).to_string());
    Ok(())
}

/// The version string an [`EpInput`] carries for `v`.
fn plugin_version_label(v: PluginVersion) -> &'static str {
    match v {
        PluginVersion::Ranger2_5_0 => "2.5.0",
        PluginVersion::Ranger2_8_0 => "2.8.0",
        PluginVersion::Ranger2_9_0 => "2.9.0",
    }
}

/// The inverse of [`plugin_version_label`]; `None` for a string it never produces.
pub(crate) fn plugin_version_from_label(label: &str) -> Option<PluginVersion> {
    match label {
        "2.5.0" => Some(PluginVersion::Ranger2_5_0),
        "2.8.0" => Some(PluginVersion::Ranger2_8_0),
        "2.9.0" => Some(PluginVersion::Ranger2_9_0),
        _ => None,
    }
}

/// One profile's infrastructure inputs (governance SP2a, D2), with the
/// service name and type the Ranger renderer needs.
pub(crate) struct LoadedInfra {
    pub service_name: String,
    pub service_type: String,
    pub inputs: egret_perm_ir::lower::infra::InfraInputs,
}

/// What the engines bound to one profile make of its infrastructure inputs.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EngineFlags {
    pub delegating: bool,
    pub delegator_impersonates: bool,
    pub user_baseline: bool,
    pub native_monitor: bool,
    pub query_log: bool,
}

/// [`EngineFlags`] of `engines` (`(type, origin, spec)` rows). `opa`: the
/// profile is served through the OPA surface, whose Trino plugin checks the
/// per-query operations (impersonate self, execute query, query timeout) on
/// EVERY session of EVERY bound Trino engine, an external one included; so on
/// OPA any bound Trino engine takes the per-user baseline (KI-354). Ranger
/// keeps `needs_user_baseline` (provisioned engines only).
pub(crate) fn engine_flags(
    engines: &[(String, String, serde_json::Value)],
    opa: bool,
) -> EngineFlags {
    use egret_core::engine_delegation::{
        delegator_impersonates, monitor_signs_in_as_service_user, needs_user_baseline,
        qualifies_for_infra,
    };
    let qualifying: Vec<&(String, String, serde_json::Value)> = engines
        .iter()
        .filter(|(t, origin, spec)| qualifies_for_infra(t, origin, spec))
        .collect();
    EngineFlags {
        delegating: !qualifying.is_empty(),
        delegator_impersonates: qualifying
            .iter()
            .any(|(t, _, spec)| delegator_impersonates(t, spec)),
        user_baseline: engines
            .iter()
            .any(|(t, origin, _)| needs_user_baseline(t, origin) || (opa && t == "trino")),
        native_monitor: engines
            .iter()
            .any(|(t, origin, spec)| monitor_signs_in_as_service_user(t, origin, spec)),
        query_log: engines
            .iter()
            .any(|(t, origin, _)| writes_query_log(t, origin)),
    }
}

/// Whether a bound engine of `engine_type` and `origin` writes the StarRocks
/// query log: a StarRocks engine egret provisioned (its AuditLoader runs as
/// `QUERY_LOG_LOADER_PRINCIPAL`). An external engine is not egret's to guard.
pub(crate) fn writes_query_log(engine_type: &str, origin: &str) -> bool {
    engine_type == "starrocks" && origin != egret_core::engine_delegation::ORIGIN_EXTERNAL
}

/// Read what the infrastructure statements of profile `service_id` depend on,
/// on the caller's connection. `None` when the profile is not one this
/// compiler targets (see [`crate::trigger::engine_type_for`]).
///
/// The engine admins are read only when some bound engine qualifies: an
/// admin's missing username is minted on that read under
/// [`MissingUsername::Mint`](crate::members::MissingUsername::Mint) (left out
/// under `Omit`, the OPA snapshot), and a profile that gets no `egret-admin`
/// row must not mint one.
pub(crate) async fn load_infra_inputs(
    conn: &mut sqlx::PgConnection,
    service_id: i64,
    missing: crate::members::MissingUsername,
    opa: bool,
) -> Result<Option<LoadedInfra>, CompileError> {
    let svc: Option<(String, String)> =
        sqlx::query_as("SELECT name, type FROM policy.authz_services WHERE id = $1")
            .bind(service_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(CompileError::from_db)?;
    let Some((service_name, service_type)) = svc else {
        return Ok(None);
    };
    let Some(engine) = crate::trigger::engine_type_for(&service_type) else {
        return Ok(None);
    };
    let engines: Vec<(String, String, serde_json::Value)> = sqlx::query_as(
        "SELECT type, origin, spec FROM engine_mgmt.engines WHERE authz_service_id = $1",
    )
    .bind(service_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    let flags = engine_flags(&engines, opa);
    let EngineFlags {
        delegating,
        delegator_impersonates,
        user_baseline,
        native_monitor,
        query_log,
    } = flags;
    let admins = if delegating {
        crate::members::engine_admin_usernames_via(conn, missing).await?
    } else {
        Vec::new()
    };
    Ok(Some(LoadedInfra {
        service_name,
        service_type,
        inputs: egret_perm_ir::lower::infra::InfraInputs {
            engine,
            admins,
            delegating,
            user_baseline,
            delegator_impersonates,
            native_monitor,
            query_log,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eng(t: &str, origin: &str) -> (String, String, serde_json::Value) {
        (t.into(), origin.into(), serde_json::json!({}))
    }

    /// KI-354: an external Trino engine on its own compiled OPA profile got no
    /// baseline rows, so Trino's per-query checks refused every query.
    #[test]
    fn an_external_trino_engine_on_opa_takes_the_per_user_baseline() {
        let engines = [eng("trino", "external")];
        assert!(engine_flags(&engines, true).user_baseline);
        // Ranger is unchanged: no baseline for an external engine.
        assert!(!engine_flags(&engines, false).user_baseline);
    }

    #[test]
    fn opa_widens_nothing_but_the_baseline_and_never_for_a_non_trino_engine() {
        let engines = [eng("trino", "external")];
        let on = engine_flags(&engines, true);
        let off = engine_flags(&engines, false);
        assert_eq!(
            EngineFlags {
                user_baseline: false,
                ..on
            },
            off
        );
        assert!(!engine_flags(&[eng("starrocks", "external")], true).user_baseline);
        assert!(!engine_flags(&[], true).user_baseline);
    }

    #[test]
    fn only_a_provisioned_starrocks_engine_writes_the_query_log() {
        assert!(writes_query_log("starrocks", "provisioned"));
        assert!(!writes_query_log("starrocks", "external"));
        assert!(!writes_query_log("trino", "provisioned"));
    }

    #[test]
    fn every_plugin_version_round_trips_through_its_label() {
        for v in [
            PluginVersion::Ranger2_5_0,
            PluginVersion::Ranger2_8_0,
            PluginVersion::Ranger2_9_0,
        ] {
            assert_eq!(plugin_version_from_label(plugin_version_label(v)), Some(v));
        }
    }
}
