//! D2 (#1181): a `svc_dbt_*` run-as principal granted `build` on its environment's schema reaches
//! that schema and nothing else on StarRocks.
//!
//! The grant is compiled by the real compiler and the artifact is asked, through
//! `egret-ranger-eval` exactly as an engine plugin would be, for access to its own schema and for
//! everything around it. Pure: no database, no engine.

use egret_perm::{
    Action, EngineType, Grant, GrantOrigin, Principal, PrincipalKind, PrincipalSet, Scope,
};
use egret_perm_compile::compile_grant;
use egret_policy::admin::access_to_ranger_json;
use egret_ranger_eval::eval::{evaluate, AccessRequest, Decision, EngineConfig, PluginVersion};
use egret_ranger_eval::model::ServicePolicySet;
use egret_ranger_eval::resource::RequestResource;
use egret_ranger_eval::servicedef::ServiceDef;
use serde_json::json;
use uuid::Uuid;

#[path = "common/corpus.rs"]
mod corpus;

const SVC: &str = "svc_dbt_acme_prod";
const SCHEMA: &str = "analytics_prod";
/// What `read + write + create + build` mean on StarRocks (`egret_perm::engine_accesses`).
const OWN_SCHEMA_ACCESS: [&str; 8] = [
    "select",
    "insert",
    "update",
    "delete",
    "create table",
    "create view",
    "drop",
    "alter",
];

fn grant(user: &str, actions: Vec<Action>, schema: &str, table: Option<&str>) -> Grant {
    Grant {
        id: Uuid::nil(),
        effect: egret_perm::Effect::Allow,
        actions,
        scope: Scope {
            catalog_id: Uuid::nil(),
            schema: Some(schema.into()),
            table: table.map(str::to_string),
            column: None,
        },
        principals: PrincipalSet {
            include: vec![Principal {
                kind: PrincipalKind::User,
                r#ref: user.into(),
            }],
            exclude: vec![],
        },
        origin: GrantOrigin::Explicit,
    }
}

/// The env's role: read, write, create and build on its own schema.
fn env_grant() -> Grant {
    grant(
        SVC,
        vec![Action::Read, Action::Write, Action::Create, Action::Build],
        SCHEMA,
        None,
    )
}

fn policy_set(g: &Grant) -> ServicePolicySet {
    let input = compile_grant(g, "warehouse", "sr-p", EngineType::StarRocks).expect("compiles");
    let mut p = access_to_ranger_json(&input);
    p["id"] = json!(1);
    p["name"] = json!("svc grant");
    serde_json::from_value(json!({
        "serviceName": "sr-p", "serviceId": 1, "policyVersion": 1,
        "policies": [p], "serviceDef": corpus::def_json("starrocks.json"),
    }))
    .expect("envelope")
}

fn ask(set: &ServicePolicySet, user: &str, access: &str, res: &[(&str, &str)]) -> Decision {
    let mut r = RequestResource::new();
    for (k, v) in res {
        r.insert(*k, *v);
    }
    let req = AccessRequest {
        user: user.into(),
        groups: Default::default(),
        roles: Default::default(),
        access_type: access.into(),
        resource: r,
        owner: None,
        resolved_tags: None,
    };
    let cfg = EngineConfig {
        engine: Some(egret_ranger_eval::eval::EngineType::StarRocks),
        plugin_version: Some(PluginVersion::Ranger2_8_0),
        ..EngineConfig::without_super_users()
    };
    let def = ServiceDef::parse(&corpus::def_json("starrocks.json"));
    evaluate(set, &req, &def, &cfg)
}

fn allowed(d: &Decision) -> bool {
    matches!(d, Decision::Allowed { .. })
}

fn table(cat: &str, db: &str, t: &str) -> Vec<(&'static str, String)> {
    vec![
        ("catalog", cat.to_string()),
        ("database", db.to_string()),
        ("table", t.to_string()),
    ]
}

fn ask_t(
    set: &ServicePolicySet,
    user: &str,
    access: &str,
    r: &[(&'static str, String)],
) -> Decision {
    let pairs: Vec<(&str, &str)> = r.iter().map(|(k, v)| (*k, v.as_str())).collect();
    ask(set, user, access, &pairs)
}

#[test]
fn the_run_as_account_builds_in_its_own_schema() {
    let set = policy_set(&env_grant());
    for access in OWN_SCHEMA_ACCESS {
        let d = ask_t(&set, SVC, access, &table("warehouse", SCHEMA, "orders"));
        assert!(allowed(&d), "{access} on its own schema: {d:?}");
    }
}

#[test]
fn the_run_as_account_cannot_reach_another_schema_catalog_or_user() {
    let set = policy_set(&env_grant());
    let foreign = [
        // another database in the same catalog, a prefix and a suffix of its own name
        table("warehouse", "finance", "payroll"),
        table("warehouse", "analytics_prod2", "orders"),
        table("warehouse", "analytics", "orders"),
        table("warehouse", "x_analytics_prod", "orders"),
        // the same names in another catalog
        table("other_catalog", SCHEMA, "orders"),
        table("default_catalog", SCHEMA, "orders"),
        // the information schema and the sys database
        table("warehouse", "information_schema", "tables"),
        table("warehouse", "_statistics_", "column_statistics"),
    ];
    for access in OWN_SCHEMA_ACCESS {
        for r in &foreign {
            let d = ask_t(&set, SVC, access, r);
            assert!(!allowed(&d), "{access} on {r:?} must not be allowed: {d:?}");
        }
    }
    // the grant is the account's alone: the sibling environment's account and a person get nothing
    for other in ["svc_dbt_acme_dev", "svc_dbt_acm_prod", "alice"] {
        let d = ask_t(&set, other, "select", &table("warehouse", SCHEMA, "orders"));
        assert!(!allowed(&d), "{other}: {d:?}");
    }
}

#[test]
fn the_run_as_account_never_gets_grant_or_admin_privileges() {
    let set = policy_set(&env_grant());
    for access in [
        "grant",
        "revoke",
        "operate",
        "export",
        "file",
        "plugin",
        "usage",
        "impersonate",
    ] {
        let d = ask_t(&set, SVC, access, &table("warehouse", SCHEMA, "orders"));
        assert!(!allowed(&d), "{access} must not be allowed: {d:?}");
    }
}

#[test]
fn a_table_scoped_role_reaches_only_that_table() {
    let g = grant(SVC, vec![Action::Read], SCHEMA, Some("orders"));
    let set = policy_set(&g);
    assert!(allowed(&ask_t(
        &set,
        SVC,
        "select",
        &table("warehouse", SCHEMA, "orders")
    )));
    for t in ["customers", "orders2", "xorders"] {
        let d = ask_t(&set, SVC, "select", &table("warehouse", SCHEMA, t));
        assert!(!allowed(&d), "{t}: {d:?}");
    }
    let d = ask_t(&set, SVC, "insert", &table("warehouse", SCHEMA, "orders"));
    assert!(!allowed(&d), "a read grant does not write: {d:?}");
}

#[test]
fn a_wildcard_schema_cannot_widen_a_run_as_grant_to_every_schema() {
    for schema in ["*", "**"] {
        let g = grant(SVC, vec![Action::Read], schema, Some("orders"));
        assert!(
            compile_grant(&g, "warehouse", "sr-p", EngineType::StarRocks).is_err(),
            "{schema:?} over a named table must be refused"
        );
    }
}
