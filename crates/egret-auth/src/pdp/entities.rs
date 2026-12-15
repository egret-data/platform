//! Convert a `Subject` + its `Grant`s + a `Resource` into Cedar `Entities`,
//! request UIDs, and per-grant template-linked policies.

use cedar_policy::{
    Entities, Entity, EntityUid, PolicyId, PolicySet, RestrictedExpression, SlotId,
};
use egret_core::authz::{Resource, Subject};
use egret_core::{Error, Result};
use std::collections::HashMap;

use crate::grants::Grant;

/// Map a role_id -> role name (resolved once per request from the DB by the caller).
pub type RoleNames = HashMap<uuid::Uuid, String>;

/// Parse a Cedar entity uid built from ids/kinds; a malformed one (e.g. an object
/// kind containing a quote) is a typed `Internal` error, never a panic.
fn parse_uid(raw: String) -> Result<EntityUid> {
    raw.parse()
        .map_err(|e| Error::Internal(anyhow::anyhow!("invalid entity uid {raw}: {e}")))
}

fn user_uid(s: &Subject) -> Result<EntityUid> {
    parse_uid(format!("Egret::User::\"{}\"", s.user_id.0))
}
fn platform_uid() -> Result<EntityUid> {
    parse_uid("Egret::Platform::\"root\"".to_string())
}
fn workspace_uid(id: uuid::Uuid) -> Result<EntityUid> {
    parse_uid(format!("Egret::Workspace::\"{id}\""))
}
fn resource_uid(r: &Resource) -> Result<EntityUid> {
    match r {
        Resource::Platform => platform_uid(),
        Resource::Workspace(w) => workspace_uid(w.0),
        Resource::Object(o) => parse_uid(format!("Egret::Object::\"{}:{}\"", o.kind, o.id)),
    }
}
fn scope_uid(
    scope_type: &str,
    scope_id: Option<uuid::Uuid>,
    object_type: Option<&str>,
) -> Result<EntityUid> {
    let raw = match scope_type {
        "platform" => "Egret::Platform::\"root\"".to_string(),
        "workspace" => {
            let id = scope_id.ok_or_else(|| {
                Error::Internal(anyhow::anyhow!("workspace grant scope is missing an id"))
            })?;
            format!("Egret::Workspace::\"{id}\"")
        }
        "object" => {
            let object_type = object_type.ok_or_else(|| {
                Error::Internal(anyhow::anyhow!(
                    "object grant scope is missing an object_type"
                ))
            })?;
            let id = scope_id.ok_or_else(|| {
                Error::Internal(anyhow::anyhow!("object grant scope is missing an id"))
            })?;
            format!("Egret::Object::\"{object_type}:{id}\"")
        }
        other => {
            return Err(Error::Internal(anyhow::anyhow!(
                "unsupported grant scope_type: {other}"
            )));
        }
    };
    raw.parse()
        .map_err(|e| Error::Internal(anyhow::anyhow!("invalid grant scope entity uid: {e}")))
}

/// Build entities: the user, its group memberships, and the resource hierarchy
/// (Workspace in Platform). Grants' scope entities are included so `resource in
/// ?resource` resolves.
///
/// `object_tags` are the classification tag KEYS carried by the object under
/// decision; they become the Object entity's `tags` Set attribute so a
/// classification `forbid` policy can gate on `resource.tags.contains("<key>")`.
/// For non-Object resources the slice is ignored (pass `&[]`).
pub fn build_entities(
    subject: &Subject,
    resource: &Resource,
    object_tags: &[String],
) -> Result<Entities> {
    let mut es: Vec<Entity> = Vec::new();
    let groups = subject
        .group_ids
        .iter()
        .map(|g| parse_uid(format!("Egret::Group::\"{}\"", g.0)))
        .collect::<Result<std::collections::HashSet<EntityUid>>>()?;
    es.push(Entity::new_no_attrs(user_uid(subject)?, groups));
    // Platform is the root of the resource hierarchy.
    let platform = platform_uid()?;
    es.push(Entity::new_no_attrs(platform.clone(), Default::default()));
    match resource {
        Resource::Platform => {}
        Resource::Workspace(w) => {
            es.push(Entity::new_no_attrs(
                workspace_uid(w.0)?,
                std::iter::once(platform).collect(),
            ));
        }
        Resource::Object(o) => {
            // Workspace in Platform.
            let ws = workspace_uid(o.workspace_id.0)?;
            es.push(Entity::new_no_attrs(
                ws.clone(),
                std::iter::once(platform).collect(),
            ));
            // The object's parent is its folder (if any), else the workspace.
            let object_parent: EntityUid = match o.folder_id {
                Some(fid) => {
                    let folder = parse_uid(format!("Egret::Object::\"folder:{fid}\""))?;
                    // Folder in Workspace.
                    es.push(Entity::new_no_attrs(
                        folder.clone(),
                        std::iter::once(ws).collect(),
                    ));
                    folder
                }
                None => ws,
            };
            // Object in (folder | workspace), carrying its classification tag keys
            // as a `tags` Set attribute so a classification `forbid` can gate on
            // `resource.tags.contains("<key>")`.
            let obj = resource_uid(resource)?;
            let mut attrs = HashMap::new();
            attrs.insert(
                "tags".to_string(),
                RestrictedExpression::new_set(
                    object_tags
                        .iter()
                        .cloned()
                        .map(RestrictedExpression::new_string),
                ),
            );
            es.push(
                Entity::new(obj, attrs, std::iter::once(object_parent).collect())
                    .map_err(|e| Error::Internal(anyhow::anyhow!("object entity: {e}")))?,
            );
        }
    }
    Entities::from_entities(es, None)
        .map_err(|e| Error::Internal(anyhow::anyhow!("entities build: {e}")))
}

/// Whether `grants` make the subject a platform admin: a platform-scoped
/// `allow` grant of the `platform_admin` role. This is the request context's
/// `is_platform_admin` flag, which exempts the subject from the admin-graph and
/// classification `forbid`s, so a `deny` grant must never set it (P5b). The
/// grants come from `grants_for`, which already drops a lapsed one.
pub fn holds_platform_admin(grants: &[Grant], role_names: &RoleNames) -> bool {
    grants.iter().any(|g| {
        g.scope_type == "platform"
            && g.effect == "allow"
            && role_names.get(&g.role_id).map(String::as_str) == Some("platform_admin")
    })
}

/// One template-linked policy per grant, binding ?principal (the granted
/// principal) and ?resource (the grant's scope). Returns the augmented policy set.
///
/// A grant whose `role_id` is absent from `role_names` (no compiled template:
/// e.g. a role created after the PDP's template set was built, or inconsistent
/// data) is handled **fail-closed**:
/// - `allow`: skipped with a `warn!` — it grants nothing (the safe direction);
/// - `deny` (any non-`allow` effect): the template to link does not exist, so the
///   deny cannot be enforced; dropping it would silently widen access. The whole
///   decision is refused with `Error::Internal` (and an `error!` log) instead,
///   until the template set catches up (the next `RolesChanged` reload).
pub fn link_grants(
    mut policies: PolicySet,
    subject: &Subject,
    grants: &[Grant],
    role_names: &RoleNames,
) -> Result<PolicySet> {
    let principal = user_uid(subject)?;
    for (i, g) in grants.iter().enumerate() {
        if !role_names.contains_key(&g.role_id) {
            if g.effect == "allow" {
                tracing::warn!(
                    role_id = %g.role_id, scope_type = %g.scope_type,
                    "allow grant references a role with no compiled template; skipped (grants nothing)"
                );
                continue;
            }
            tracing::error!(
                role_id = %g.role_id, scope_type = %g.scope_type, effect = %g.effect,
                "deny grant references a role with no compiled template; refusing the decision (fail-closed)"
            );
            return Err(Error::Internal(anyhow::anyhow!(
                "deny grant {i} references unknown role {}; refusing decision (fail-closed)",
                g.role_id
            )));
        }
        // Templates are keyed by role_id (UUID), matching `CedarPdp::build`, so a
        // workspace role sharing a platform role's name links its OWN template.
        // A deny grant links the `forbid` counterpart (`role-deny:{id}`) so Cedar's
        // forbid-beats-permit yields deny-wins.
        let template_id: PolicyId = if g.effect == "deny" {
            format!("role-deny:{}", g.role_id)
        } else {
            format!("role:{}", g.role_id)
        }
        .parse()
        .map_err(|e| Error::Internal(anyhow::anyhow!("template id for grant {i}: {e}")))?;
        let link_id: PolicyId = format!("grant-{i}")
            .parse()
            .map_err(|e| Error::Internal(anyhow::anyhow!("link id for grant {i}: {e}")))?;
        let mut vals = HashMap::new();
        vals.insert(SlotId::principal(), principal.clone());
        vals.insert(
            SlotId::resource(),
            scope_uid(&g.scope_type, g.scope_id, g.object_type.as_deref())?,
        );
        policies
            .link(template_id, link_id, vals)
            .map_err(|e| Error::Internal(anyhow::anyhow!("link grant {i}: {e}")))?;
    }
    Ok(policies)
}

pub fn request_uids(
    subject: &Subject,
    action: &str,
    resource: &Resource,
) -> Result<(EntityUid, EntityUid, EntityUid)> {
    Ok((
        user_uid(subject)?,
        parse_uid(format!("Egret::Action::\"{action}\""))?,
        resource_uid(resource)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdp::templates::template_for_role;
    use cedar_policy::{Authorizer, Context, Decision, Request, Template};
    use egret_core::ids::{UserId, WorkspaceId};

    /// P5b row 1: a `deny` `platform_admin` grant does not set the context's
    /// `is_platform_admin` flag (the exemption from the admin-graph and
    /// classification `forbid`s); an `allow` one does. (`grants_for` already
    /// drops a lapsed grant before this runs.)
    #[test]
    fn a_deny_platform_admin_grant_is_no_platform_admin() {
        // Arrange
        let admin_role = uuid::Uuid::new_v4();
        let names: RoleNames =
            std::iter::once((admin_role, "platform_admin".to_string())).collect();
        let grant = |effect: &str| Grant {
            role_id: admin_role,
            scope_type: "platform".into(),
            scope_id: None,
            object_type: None,
            effect: effect.into(),
        };

        // Act + Assert
        assert!(
            !holds_platform_admin(&[grant("deny")], &names),
            "a deny grant must not exempt the subject from the admin forbids"
        );
        assert!(holds_platform_admin(&[grant("allow")], &names));
        assert!(holds_platform_admin(
            &[grant("deny"), grant("allow")],
            &names
        ));
    }

    #[test]
    fn workspace_grant_allows_scoped_action() {
        let uid = UserId::new();
        let ws = WorkspaceId::new();
        let subject = Subject {
            impersonator: None,
            user_id: uid,
            group_ids: vec![],
        };
        let role_id = uuid::Uuid::new_v4();

        let mut ps = PolicySet::new();
        // Cedar's `@id(...)` annotation is NOT used as the template PolicyId by
        // `FromStr`/`parse(None, ..)` (it defaults to "policy0"); the id must be
        // set explicitly so `link_grants` can find it by `role:<role_id>`.
        let tmpl = Template::parse(
            Some(format!("role:{role_id}").parse().unwrap()),
            template_for_role("ws_editor", "workspace", &["dashboard:read".into()]),
        )
        .unwrap();
        ps.add_template(tmpl).unwrap();
        let names: RoleNames = std::iter::once((role_id, "ws_editor".to_string())).collect();
        let grants = vec![Grant {
            role_id,
            scope_type: "workspace".into(),
            scope_id: Some(ws.0),
            object_type: None,
            effect: "allow".into(),
        }];
        let ps = link_grants(ps, &subject, &grants, &names).expect("link grants");

        let resource = Resource::Workspace(ws);
        let entities = build_entities(&subject, &resource, &[]).unwrap();
        let (p, a, r) = request_uids(&subject, "dashboard:read", &resource).unwrap();
        let req = Request::new(p, a, r, Context::empty(), None).unwrap();
        let resp = Authorizer::new().is_authorized(&req, &ps, &entities);
        assert_eq!(resp.decision(), Decision::Allow);

        // A different workspace is denied.
        let other = Resource::Workspace(WorkspaceId::new());
        let entities2 = build_entities(&subject, &other, &[]).unwrap();
        let (p2, a2, r2) = request_uids(&subject, "dashboard:read", &other).unwrap();
        let req2 = Request::new(p2, a2, r2, Context::empty(), None).unwrap();
        assert_eq!(
            Authorizer::new()
                .is_authorized(&req2, &ps, &entities2)
                .decision(),
            Decision::Deny
        );
    }

    /// Build a linked policy set for a ws_viewer template scoped to a single
    /// object-scoped grant, plus the (role_id) used.
    fn viewer_ps_for_grant(subject: &Subject, grant: Grant) -> PolicySet {
        let role_id = grant.role_id;
        let mut ps = PolicySet::new();
        let tmpl = Template::parse(
            Some(format!("role:{role_id}").parse().unwrap()),
            template_for_role("ws_viewer", "workspace", &["dashboard:read".into()]),
        )
        .unwrap();
        ps.add_template(tmpl).unwrap();
        let names: RoleNames = std::iter::once((role_id, "ws_viewer".to_string())).collect();
        link_grants(ps, subject, &[grant], &names).expect("link grants")
    }

    fn decide(ps: &PolicySet, subject: &Subject, resource: &Resource) -> Decision {
        let entities = build_entities(subject, resource, &[]).unwrap();
        let (p, a, r) = request_uids(subject, "dashboard:read", resource).unwrap();
        let req = Request::new(p, a, r, Context::empty(), None).unwrap();
        Authorizer::new()
            .is_authorized(&req, ps, &entities)
            .decision()
    }

    fn object(kind: &str, id: uuid::Uuid, folder: Option<uuid::Uuid>, ws: WorkspaceId) -> Resource {
        Resource::Object(egret_core::authz::ObjectRef {
            kind: kind.into(),
            id,
            folder_id: folder,
            workspace_id: ws,
        })
    }

    /// Access P3.3: a classification `forbid` gates a tagged object on the
    /// request context's `roles`. Deny-wins (forbid > permit) so a tagged object
    /// is DENIED unless the context lists a cleared role (or platform_admin).
    #[test]
    fn classification_forbid_gates_tagged_object_on_context_roles() {
        use crate::pdp::templates::classification_forbid;

        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let ws = WorkspaceId::new();
        let d1 = uuid::Uuid::new_v4();
        let role_id = uuid::Uuid::new_v4();

        // A ws_viewer template linked to a workspace grant → permits dashboard:read.
        let mut base = PolicySet::new();
        base.add_template(
            Template::parse(
                Some(format!("role:{role_id}").parse().unwrap()),
                template_for_role("ws_viewer", "workspace", &["dashboard:read".into()]),
            )
            .unwrap(),
        )
        .unwrap();
        let names: RoleNames = std::iter::once((role_id, "ws_viewer".to_string())).collect();
        let grants = vec![Grant {
            role_id,
            scope_type: "workspace".into(),
            scope_id: Some(ws.0),
            object_type: None,
            effect: "allow".into(),
        }];
        let permit_ps = link_grants(base, &subject, &grants, &names).expect("link grants");

        // + a classification forbid: tag `confidential` requires `finance_cleared`.
        let mut gated = permit_ps.clone();
        gated
            .add(
                cedar_policy::Policy::parse(
                    Some("classification:test".parse().unwrap()),
                    classification_forbid("confidential", &["finance_cleared".into()], &[]),
                )
                .unwrap(),
            )
            .unwrap();

        // Decide a dashboard-read on `d1` with the given context.roles, tag keys,
        // and scope-correct `is_platform_admin` flag.
        let decide_ctx =
            |ps: &PolicySet, tags: &[String], roles: &[&str], is_admin: bool| -> Decision {
                let resource = object("dashboard", d1, None, ws);
                let entities = build_entities(&subject, &resource, tags).unwrap();
                let (p, a, r) = request_uids(&subject, "dashboard:read", &resource).unwrap();
                let ctx = Context::from_json_value(
                    serde_json::json!({ "is_platform_admin": is_admin, "roles": roles }),
                    None,
                )
                .unwrap();
                let req = Request::new(p, a, r, ctx, None).unwrap();
                Authorizer::new()
                    .is_authorized(&req, ps, &entities)
                    .decision()
            };

        let confidential = vec!["confidential".to_string()];

        // (a) tagged + NOT cleared (only ws_viewer) → Deny.
        assert_eq!(
            decide_ctx(&gated, &confidential, &["ws_viewer"], false),
            Decision::Deny,
            "(a) tagged object without a cleared role must be denied"
        );
        // (b) tagged + cleared (finance_cleared) → Allow.
        assert_eq!(
            decide_ctx(
                &gated,
                &confidential,
                &["ws_viewer", "finance_cleared"],
                false
            ),
            Decision::Allow,
            "(b) a cleared role must satisfy the forbid's unless"
        );
        // (c) tagged + scope-correct is_platform_admin flag → Allow (never locked out).
        assert_eq!(
            decide_ctx(&gated, &confidential, &[], true),
            Decision::Allow,
            "(c) a platform_admin (scope-correct flag) is never locked out of a tagged object"
        );
        // (c2) FIX 3: a WORKSPACE role merely NAMED `platform_admin` (bare name in
        // context.roles, WITHOUT the is_platform_admin flag) must NOT bypass — the
        // exemption keys on the scope-correct flag, not the role name.
        assert_eq!(
            decide_ctx(&gated, &confidential, &["platform_admin"], false),
            Decision::Deny,
            "(c2) a ws role named platform_admin must NOT bypass without the flag"
        );
        // (d) SAME forbid in the set but object UNtagged (tags:[]) → Allow (when is false).
        assert_eq!(
            decide_ctx(&gated, &[], &["ws_viewer"], false),
            Decision::Allow,
            "(d) an untagged object is unaffected by the classification forbid"
        );
        // (e) object tagged confidential but NO classification forbid in the set → Allow.
        assert_eq!(
            decide_ctx(&permit_ps, &confidential, &["ws_viewer"], false),
            Decision::Allow,
            "(e) a tag with no policy is informational only — no gate"
        );
        // (f) deny-grant-not-clearance (FIX 2, at the Cedar layer): `authorize`
        // builds context.roles from ALLOW grants only, so a subject whose ONLY
        // source of `finance_cleared` is a DENY grant arrives here with that role
        // ABSENT from context.roles → the gate still denies.
        assert_eq!(
            decide_ctx(&gated, &confidential, &["ws_viewer"], false),
            Decision::Deny,
            "(f) a deny-effect clearance grant is filtered out of context.roles → still denied"
        );
    }

    /// Access P3.4: a classification `forbid` whose clearance is a GROUP gates a
    /// tagged object on the request context's `groups`. Cleared = required role OR
    /// required group; platform_admin always exempt.
    #[test]
    fn classification_forbid_gates_tagged_object_on_context_groups() {
        use crate::pdp::templates::classification_forbid;

        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let ws = WorkspaceId::new();
        let d1 = uuid::Uuid::new_v4();
        let role_id = uuid::Uuid::new_v4();
        let g_cleared = uuid::Uuid::new_v4(); // the required department group
        let g_other = uuid::Uuid::new_v4(); // an unrelated group

        // ws_viewer permit (dashboard:read cascades from a ws grant).
        let mut base = PolicySet::new();
        base.add_template(
            Template::parse(
                Some(format!("role:{role_id}").parse().unwrap()),
                template_for_role("ws_viewer", "workspace", &["dashboard:read".into()]),
            )
            .unwrap(),
        )
        .unwrap();
        let names: RoleNames = std::iter::once((role_id, "ws_viewer".to_string())).collect();
        let grants = vec![Grant {
            role_id,
            scope_type: "workspace".into(),
            scope_id: Some(ws.0),
            object_type: None,
            effect: "allow".into(),
        }];
        let permit_ps = link_grants(base, &subject, &grants, &names).expect("link grants");

        // + a classification forbid gated by GROUP g_cleared AND role finance_cleared.
        let mut gated = permit_ps.clone();
        gated
            .add(
                cedar_policy::Policy::parse(
                    Some("classification:test".parse().unwrap()),
                    classification_forbid(
                        "confidential",
                        &["finance_cleared".into()],
                        &[g_cleared],
                    ),
                )
                .unwrap(),
            )
            .unwrap();

        let confidential = vec!["confidential".to_string()];
        let decide_ctx = |roles: &[&str], groups: &[uuid::Uuid], is_admin: bool| -> Decision {
            let resource = object("dashboard", d1, None, ws);
            let entities = build_entities(&subject, &resource, &confidential).unwrap();
            let (p, a, r) = request_uids(&subject, "dashboard:read", &resource).unwrap();
            let groups: Vec<String> = groups.iter().map(|g| g.to_string()).collect();
            let ctx = Context::from_json_value(
                serde_json::json!({ "is_platform_admin": is_admin, "roles": roles, "groups": groups }),
                None,
            )
            .unwrap();
            let req = Request::new(p, a, r, ctx, None).unwrap();
            Authorizer::new()
                .is_authorized(&req, &gated, &entities)
                .decision()
        };

        // In the required group → Allow.
        assert_eq!(
            decide_ctx(&[], &[g_cleared], false),
            Decision::Allow,
            "membership in the required group must clear the gate"
        );
        // In an unrelated group, no cleared role → Deny.
        assert_eq!(
            decide_ctx(&[], &[g_other], false),
            Decision::Deny,
            "an unrelated group must NOT clear the gate"
        );
        // No group but holding the cleared ROLE → Allow (role OR group).
        assert_eq!(
            decide_ctx(&["finance_cleared"], &[], false),
            Decision::Allow,
            "the cleared role alone must satisfy the gate"
        );
        // In the group OR holding the role → Allow.
        assert_eq!(
            decide_ctx(&["finance_cleared"], &[g_cleared], false),
            Decision::Allow
        );
        // No role, no group → Deny.
        assert_eq!(
            decide_ctx(&[], &[], false),
            Decision::Deny,
            "neither a cleared role nor a required group → denied"
        );
        // platform_admin flag → Allow regardless.
        assert_eq!(
            decide_ctx(&[], &[g_other], true),
            Decision::Allow,
            "platform_admin is never locked out"
        );
    }

    /// Access P3.4: a group-gated tag with BOTH clearance lists empty is NO gate
    /// (`load_inner` emits nothing; here we assert the classification helper's own
    /// both-empty behavior is a no-op gate by leaving it out of the set entirely,
    /// mirroring `load_inner`'s skip). A tagged object with no forbid → Allow.
    #[test]
    fn classification_both_empty_is_no_gate() {
        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let ws = WorkspaceId::new();
        let d1 = uuid::Uuid::new_v4();
        let role_id = uuid::Uuid::new_v4();
        let ps = viewer_ps_for_grant(
            &subject,
            Grant {
                role_id,
                scope_type: "workspace".into(),
                scope_id: Some(ws.0),
                object_type: None,
                effect: "allow".into(),
            },
        );
        // No classification forbid added (both-empty ⇒ load_inner skips) → the
        // tagged object is allowed by the underlying permit.
        let resource = object("dashboard", d1, None, ws);
        let entities = build_entities(&subject, &resource, &["confidential".to_string()]).unwrap();
        let (p, a, r) = request_uids(&subject, "dashboard:read", &resource).unwrap();
        let req = Request::new(p, a, r, Context::empty(), None).unwrap();
        assert_eq!(
            Authorizer::new()
                .is_authorized(&req, &ps, &entities)
                .decision(),
            Decision::Allow,
            "a both-empty classification policy is no gate"
        );
    }

    #[test]
    fn folder_grant_reaches_items_in_that_folder_only() {
        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let ws = WorkspaceId::new();
        let f1 = uuid::Uuid::new_v4();
        let f2 = uuid::Uuid::new_v4();
        let d1 = uuid::Uuid::new_v4();

        // A folder grant on F1: ?resource = Egret::Object::"folder:<F1>".
        let ps = viewer_ps_for_grant(
            &subject,
            Grant {
                role_id: uuid::Uuid::new_v4(),
                scope_type: "object".into(),
                scope_id: Some(f1),
                object_type: Some("folder".into()),
                effect: "allow".into(),
            },
        );

        // A dashboard IN folder F1 is allowed.
        assert_eq!(
            decide(&ps, &subject, &object("dashboard", d1, Some(f1), ws)),
            Decision::Allow,
            "folder grant must reach a dashboard inside that folder"
        );
        // The SAME dashboard in a DIFFERENT folder F2 is denied.
        assert_eq!(
            decide(&ps, &subject, &object("dashboard", d1, Some(f2), ws)),
            Decision::Deny,
            "folder grant must NOT reach an item in a different folder"
        );
    }

    #[test]
    fn workspace_scope_without_id_returns_error() {
        let err = scope_uid("workspace", None, None)
            .expect_err("a workspace scope without an id must be rejected, not panic");
        assert!(
            err.to_string()
                .contains("workspace grant scope is missing an id"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn object_scope_without_type_or_id_returns_error() {
        let id = uuid::Uuid::new_v4();
        let err = scope_uid("object", Some(id), None)
            .expect_err("an object scope without object_type must be rejected");
        assert!(
            err.to_string().contains("object_type"),
            "unexpected error: {err}"
        );

        let err = scope_uid("object", None, Some("dashboard"))
            .expect_err("an object scope without an id must be rejected");
        assert!(
            err.to_string().contains("missing an id"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn link_grants_propagates_scope_error() {
        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let role_id = uuid::Uuid::new_v4();
        let names: RoleNames = std::iter::once((role_id, "ws_editor".to_string())).collect();
        let grants = vec![Grant {
            role_id,
            scope_type: "workspace".into(),
            scope_id: None,
            object_type: None,
            effect: "allow".into(),
        }];

        let err = link_grants(PolicySet::new(), &subject, &grants, &names)
            .expect_err("link_grants must propagate the invalid scope error");
        assert!(err
            .to_string()
            .contains("workspace grant scope is missing an id"));
    }

    #[test]
    fn unsupported_scope_type_returns_error() {
        let err = scope_uid("team", Some(uuid::Uuid::new_v4()), None)
            .expect_err("an unsupported scope type must be rejected, not panic");
        assert!(
            err.to_string().contains("unsupported grant scope_type"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn invalid_scope_entity_uid_returns_error() {
        let err = scope_uid("object", Some(uuid::Uuid::new_v4()), Some("dash\"board"))
            .expect_err("an invalid entity uid must be rejected, not panic");
        assert!(
            err.to_string().contains("invalid grant scope entity uid"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn link_grants_returns_error_when_template_is_missing() {
        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let ws = WorkspaceId::new();
        let role_id = uuid::Uuid::new_v4();
        let names: RoleNames = std::iter::once((role_id, "ws_editor".to_string())).collect();
        let grants = vec![Grant {
            role_id,
            scope_type: "workspace".into(),
            scope_id: Some(ws.0),
            object_type: None,
            effect: "allow".into(),
        }];

        let err = link_grants(PolicySet::new(), &subject, &grants, &names)
            .expect_err("a missing template must return an error, not panic");
        assert!(
            err.to_string().contains("link grant 0"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn item_grant_isolates_a_single_object() {
        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let ws = WorkspaceId::new();
        let f1 = uuid::Uuid::new_v4();
        let d1 = uuid::Uuid::new_v4();
        let d3 = uuid::Uuid::new_v4();

        // An item grant on D1: ?resource = Egret::Object::"dashboard:<D1>".
        let ps = viewer_ps_for_grant(
            &subject,
            Grant {
                role_id: uuid::Uuid::new_v4(),
                scope_type: "object".into(),
                scope_id: Some(d1),
                object_type: Some("dashboard".into()),
                effect: "allow".into(),
            },
        );

        // D1 itself is allowed.
        assert_eq!(
            decide(&ps, &subject, &object("dashboard", d1, Some(f1), ws)),
            Decision::Allow,
            "item grant must authorize the granted object"
        );
        // A sibling D3 in the SAME folder is denied.
        assert_eq!(
            decide(&ps, &subject, &object("dashboard", d3, Some(f1), ws)),
            Decision::Deny,
            "item grant must NOT authorize a sibling in the same folder"
        );
    }

    /// Fixtures for the missing-role tests: a permit + deny template pair for a
    /// known role, mirroring what `CedarPdp::build` registers.
    fn known_role_ps() -> (PolicySet, uuid::Uuid, RoleNames) {
        let role_id = uuid::Uuid::new_v4();
        let perms = ["dashboard:read".to_string()];
        let mut ps = PolicySet::new();
        ps.add_template(
            Template::parse(
                Some(format!("role:{role_id}").parse().unwrap()),
                template_for_role("ws_viewer", "workspace", &perms),
            )
            .unwrap(),
        )
        .unwrap();
        ps.add_template(
            Template::parse(
                Some(format!("role-deny:{role_id}").parse().unwrap()),
                crate::pdp::templates::deny_template_for_role("ws_viewer", "workspace", &perms),
            )
            .unwrap(),
        )
        .unwrap();
        let names: RoleNames = std::iter::once((role_id, "ws_viewer".to_string())).collect();
        (ps, role_id, names)
    }

    fn ws_grant(role_id: uuid::Uuid, ws: WorkspaceId, effect: &str) -> Grant {
        Grant {
            role_id,
            scope_type: "workspace".into(),
            scope_id: Some(ws.0),
            object_type: None,
            effect: effect.into(),
        }
    }

    /// S3 (#1205): a deny grant whose role has no template cannot be enforced, so
    /// `link_grants` refuses (fail-closed) rather than silently dropping it.
    #[test]
    fn deny_grant_with_missing_role_is_refused() {
        let (ps, role_id, names) = known_role_ps();
        let ws = WorkspaceId::new();
        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let ghost = uuid::Uuid::new_v4();
        // Deny alongside a valid allow: the whole link is still refused.
        let grants = vec![ws_grant(role_id, ws, "allow"), ws_grant(ghost, ws, "deny")];
        let err = link_grants(ps, &subject, &grants, &names).unwrap_err();
        assert!(matches!(err, Error::Internal(_)), "got {err:?}");
        assert!(err.to_string().contains(&ghost.to_string()));
    }

    /// An allow grant with a missing role is skipped: it grants nothing, and the
    /// other (known) grants still link.
    #[test]
    fn allow_grant_with_missing_role_is_skipped_and_grants_nothing() {
        let (ps, role_id, names) = known_role_ps();
        let ws = WorkspaceId::new();
        let other_ws = WorkspaceId::new();
        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let grants = vec![
            ws_grant(uuid::Uuid::new_v4(), other_ws, "allow"),
            ws_grant(role_id, ws, "allow"),
        ];
        let ps = link_grants(ps, &subject, &grants, &names).expect("link");
        assert_eq!(
            decide(&ps, &subject, &Resource::Workspace(ws)),
            Decision::Allow
        );
        assert_eq!(
            decide(&ps, &subject, &Resource::Workspace(other_ws)),
            Decision::Deny
        );
    }

    /// A malformed object kind (quote) is a typed error, not a panic.
    #[test]
    fn malformed_object_kind_is_an_error_not_a_panic() {
        let subject = Subject {
            impersonator: None,
            user_id: UserId::new(),
            group_ids: vec![],
        };
        let r = object("da\"sh", uuid::Uuid::new_v4(), None, WorkspaceId::new());
        assert!(build_entities(&subject, &r, &[]).is_err());
        assert!(request_uids(&subject, "dashboard:read", &r).is_err());
    }
}
