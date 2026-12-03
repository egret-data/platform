//! KI-353: on a profile whose engines may run view-lineage EXPLAIN (a
//! provisioned JWT-mode Trino engine, the Ranger transform's eligibility), the
//! reserved lineage principal reads unmasked, as the Ranger download's
//! transform serves it: `use` + `select` on every catalog, deny exceptions on
//! the read accesses, a leading MASK_NONE / empty-filter item. Everyone else
//! and every non-eligible profile are unchanged, and the principal is still
//! refused every access `egret_perm_ir::lineage` does not keep.

use egret_perm_eval::{Decision, Resource, Snapshot, SnapshotInput};
use egret_perm_ir::audience::{Audience, Member, MemberName, Via};
use egret_perm_ir::statement::*;
use uuid::Uuid;

const LP: &str = "egret-lineage";

fn who(users: &[&str]) -> Audience {
    Audience {
        include: users
            .iter()
            .map(|n| Member {
                name: if *n == "*" {
                    MemberName::Everyone
                } else {
                    MemberName::User((*n).into())
                },
                via: Via::Direct,
            })
            .collect(),
        except: vec![],
    }
}
fn path(c: &str, s: Option<&str>, t: Option<&str>, col: Option<&str>) -> Target {
    let l = |v: Option<&str>| v.map_or(Level::Unnamed, |v| Level::Named(v.into()));
    Target::Path(Path {
        catalog_id: None,
        catalog: c.into(),
        schema: l(s),
        table: l(t),
        column: l(col),
    })
}
fn st(n: u128, audience: Audience, target: Target, effect: Effect) -> Statement {
    Statement {
        source: Source::Grant {
            grant_id: Uuid::from_u128(n),
        },
        audience,
        target,
        effect,
        derivation: Derivation::AsDeclared,
    }
}
/// A profile where nobody is granted anything on `lake` for the lineage
/// principal, `bob` is denied read, `*` is masked on `lake.s.t.ssn` and
/// row-filtered on `lake.s.t`.
fn statements() -> Vec<Statement> {
    vec![
        st(
            1,
            who(&["bob"]),
            path("lake", Some("s"), Some("denied"), None),
            Effect::Allow {
                privileges: vec![Privilege::Read],
            },
        ),
        st(
            2,
            who(&["*"]),
            path("lake", Some("s"), Some("denied"), None),
            Effect::Deny {
                privileges: vec![Privilege::Read],
            },
        ),
        st(
            3,
            who(&["*"]),
            path("lake", Some("s"), Some("t"), Some("ssn")),
            Effect::Mask {
                mask_type: "MASK_NULL".into(),
                expression: None,
            },
        ),
        st(
            4,
            who(&["*"]),
            path("lake", Some("s"), Some("t"), None),
            Effect::RowFilter {
                expression: "region = 'us'".into(),
            },
        ),
    ]
}
fn snap(eligible: bool) -> Snapshot {
    Snapshot::build(SnapshotInput {
        service_id: 1,
        key: (1, 1),
        statements: statements(),
        classified: vec![],
        lineage_principal: LP.into(),
    })
    .unwrap()
    .with_lineage_reads(eligible)
}
fn table(t: &str) -> Resource {
    Resource::Table {
        catalog: "lake".into(),
        schema: "s".into(),
        table: t.into(),
        columns: vec!["ssn".into()],
    }
}
fn allowed(d: &Decision) -> bool {
    matches!(d, Decision::Allow { .. })
}

#[test]
fn an_eligible_profile_lets_the_lineage_principal_read_what_ranger_serves_it() {
    let s = snap(true);
    // select / use on a table nobody granted it, and one every user is denied.
    assert!(allowed(&s.decide(LP, "SelectFromColumns", &table("t"))));
    assert!(allowed(&s.decide(
        LP,
        "SelectFromColumns",
        &table("denied")
    )));
    assert!(allowed(&s.decide(
        LP,
        "AccessCatalog",
        &Resource::Catalog("lake".into())
    )));
    // Unmasked, unfiltered.
    assert!(s
        .column_masks(LP, "lake", "s", "t", &[("ssn".into(), "varchar".into())])
        .unwrap()
        .is_empty());
    assert!(s.row_filters(LP, "lake", "s", "t").unwrap().is_empty());
    assert!(s.reaches(LP, &Resource::Catalog("lake".into())));
}

#[test]
fn it_does_not_widen_anyone_else() {
    let s = snap(true);
    assert!(!allowed(&s.decide("ann", "SelectFromColumns", &table("t"))));
    assert!(!allowed(&s.decide(
        "ann",
        "SelectFromColumns",
        &table("denied")
    )));
    assert_eq!(
        s.column_masks("ann", "lake", "s", "t", &[("ssn".into(), "varchar".into())])
            .unwrap()
            .get("ssn")
            .map(String::as_str),
        Some("NULL")
    );
    assert_eq!(
        s.row_filters("ann", "lake", "s", "t").unwrap(),
        vec!["(region = 'us')".to_string()]
    );
}

#[test]
fn it_still_never_writes() {
    let s = snap(true);
    for op in ["InsertIntoTable", "DropTable", "TruncateTable"] {
        let d = s.decide(LP, op, &table("t"));
        assert!(
            matches!(&d, Decision::Deny { reason, .. } if reason.contains("lineage")),
            "{op}: {d:?}"
        );
    }
}

#[test]
fn a_profile_that_is_not_eligible_is_unchanged() {
    let s = snap(false);
    assert!(!allowed(&s.decide(LP, "SelectFromColumns", &table("t"))));
    assert!(!allowed(&s.decide(
        LP,
        "SelectFromColumns",
        &table("denied")
    )));
    assert_eq!(
        s.row_filters(LP, "lake", "s", "t").unwrap(),
        vec!["(region = 'us')".to_string()]
    );
    assert!(!s
        .column_masks(LP, "lake", "s", "t", &[("ssn".into(), "varchar".into())])
        .unwrap()
        .is_empty());
}

#[test]
fn the_flag_survives_a_splice_of_fresh_infrastructure() {
    let s = snap(true).with_infra(vec![]).unwrap();
    assert!(allowed(&s.decide(
        LP,
        "SelectFromColumns",
        &table("denied")
    )));
}
