//! The stage of a merged pull request, from sets and reverts. No database, no clock.

use egret_dbt_api::DbtPlanningDelivery;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvKind {
    Production,
    Staging,
}

/// What the pinned release of an environment contains.
#[derive(Debug, Clone)]
pub enum Contents {
    NoRelease,
    /// A release without a stored set.
    Unknown,
    Known(HashSet<Uuid>),
    /// A stored set that is older than a merge heard since: the release is not `ready`.
    Old(HashSet<Uuid>),
}

impl Contents {
    /// What the stored row of a release says. Only a `ready` row is current: a set in any
    /// other state is older than a merge heard since, or could not be refreshed.
    pub fn stored(state: Option<&str>, set: Option<HashSet<Uuid>>) -> Self {
        match set {
            Some(set) if state == Some("ready") => Contents::Known(set),
            Some(set) => Contents::Old(set),
            None => Contents::Unknown,
        }
    }

    /// The set that answers for `change`, and whether anything does. An old set says nothing
    /// about a change with a revert (of it, or of such a revert) that it does not hold: the
    /// release may hold it, and that is known only after it has been read again.
    fn set_for(&self, change: Uuid, reverts: &[Revert]) -> Option<&HashSet<Uuid>> {
        match self {
            Contents::Known(set) => Some(set),
            Contents::Old(set) => {
                let mut seen = HashSet::from([change]);
                let mut next = vec![change];
                while let Some(at) = next.pop() {
                    for r in reverts.iter().filter(|r| r.of == at) {
                        if !set.contains(&r.by) {
                            return None;
                        }
                        if seen.insert(r.by) {
                            next.push(r.by);
                        }
                    }
                }
                Some(set)
            }
            Contents::NoRelease | Contents::Unknown => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Env {
    pub kind: EnvKind,
    pub contents: Contents,
}

/// `by` reverts `of`. Only pull requests already merged into the default branch.
#[derive(Debug, Clone, Copy)]
pub struct Revert {
    pub by: Uuid,
    pub by_number: i32,
    pub of: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage {
    pub delivery: DbtPlanningDelivery,
    pub reverted_by: Option<i32>,
}

/// `change` is in the set `within`, and no revert of it counts there. A revert can itself be
/// reverted; a chain is walked without recursion, and a circle (a bad row) counts for nothing.
pub fn counts(change: Uuid, within: &dyn Fn(Uuid) -> bool, reverts: &[Revert]) -> bool {
    let mut of: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for r in reverts {
        of.entry(r.of).or_default().push(r.by);
    }
    // `None` while the pull request is still on the stack, which reads as "does not count".
    let mut known: HashMap<Uuid, Option<bool>> = HashMap::new();
    let mut stack = vec![change];
    while let Some(&at) = stack.last() {
        if matches!(known.get(&at), Some(Some(_))) {
            stack.pop();
            continue;
        }
        if !within(at) {
            known.insert(at, Some(false));
            stack.pop();
            continue;
        }
        let by = of.get(&at).map(Vec::as_slice).unwrap_or_default();
        if known.insert(at, None).is_none() {
            let unseen = by.iter().filter(|b| !known.contains_key(b));
            let before = stack.len();
            stack.extend(unseen);
            if stack.len() > before {
                continue;
            }
        }
        let reverted = by.iter().any(|b| known.get(b) == Some(&Some(true)));
        known.insert(at, Some(!reverted));
        stack.pop();
    }
    known.get(&change) == Some(&Some(true))
}

/// The stage of the merged pull request `change`; `None` when the dbt project has no
/// environment. The first rule that holds wins (spec 6.2).
pub fn stage(change: Uuid, envs: &[Env], reverts: &[Revert]) -> Option<Stage> {
    if envs.is_empty() {
        return None;
    }
    let said = |delivery| {
        Some(Stage {
            delivery,
            reverted_by: None,
        })
    };
    // An environment that is not read hides nothing that is known for certain: staging is still
    // named when production cannot be read.
    let mut unknown = false;
    for (kind, here) in [
        (EnvKind::Production, DbtPlanningDelivery::Production),
        (EnvKind::Staging, DbtPlanningDelivery::Staging),
    ] {
        for env in envs.iter().filter(|e| e.kind == kind) {
            match env.contents.set_for(change, reverts) {
                Some(set) if counts(change, &|c| set.contains(&c), reverts) => return said(here),
                Some(_) => {}
                None => unknown |= !matches!(env.contents, Contents::NoRelease),
            }
        }
    }
    if unknown {
        return said(DbtPlanningDelivery::Pending);
    }
    let reverted_by = reverts
        .iter()
        .filter(|r| r.of == change && counts(r.by, &|_| true, reverts))
        .map(|r| r.by_number)
        .max();
    match reverted_by {
        Some(n) => Some(Stage {
            delivery: DbtPlanningDelivery::Reverted,
            reverted_by: Some(n),
        }),
        None => said(DbtPlanningDelivery::Merged),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DbtPlanningDelivery as D;

    fn id(n: i32) -> Uuid {
        Uuid::from_u128(n as u128)
    }

    const C: i32 = 45;
    const R: i32 = 55;
    const R2: i32 = 58;
    const X: i32 = 60;

    /// `None`: no release. `Some(None)` reads as `?`.
    type Set = Option<Option<&'static [i32]>>;
    const NONE: Set = None;
    const UNREAD: Set = Some(None);

    fn env(kind: EnvKind, set: Set) -> Env {
        let contents = match set {
            None => Contents::NoRelease,
            Some(None) => Contents::Unknown,
            Some(Some(ns)) => Contents::Known(ns.iter().map(|&n| id(n)).collect()),
        };
        Env { kind, contents }
    }

    fn has(ns: &'static [i32]) -> Set {
        Some(Some(ns))
    }

    fn rev(by: i32, of: i32) -> Revert {
        Revert {
            by: id(by),
            by_number: by,
            of: id(of),
        }
    }

    type Row<'a> = (u32, Vec<Env>, &'a Vec<Revert>, Option<(D, Option<i32>)>);

    #[test]
    fn stage_table() {
        use EnvKind::{Production as P, Staging as S};
        let ps = |p: Set, s: Set| vec![env(P, p), env(S, s)];
        let none: Vec<Revert> = vec![];
        let r = vec![rev(R, C)];
        let rx = vec![rev(R, C), rev(X, R)];
        let two = vec![rev(R, C), rev(R2, C)];
        let two_x = vec![rev(R, C), rev(R2, C), rev(X, R)];
        let e: &[i32] = &[];
        let want = |d: D| Some((d, None));
        let by = |n: i32| Some((D::Reverted, Some(n)));
        #[rustfmt::skip]
        let table: Vec<Row> = vec![
            (1, vec![], &none, None),
            (2, ps(NONE, NONE), &none, want(D::Merged)),
            (3, ps(has(e), has(e)), &none, want(D::Merged)),
            (4, ps(has(e), has(&[C])), &none, want(D::Staging)),
            (5, ps(has(&[C]), has(&[C])), &none, want(D::Production)),
            (6, ps(has(&[C]), has(e)), &none, want(D::Production)),
            (7, ps(has(&[C]), NONE), &none, want(D::Production)),
            (8, ps(UNREAD, has(&[C])), &none, want(D::Staging)),
            (9, ps(has(e), UNREAD), &none, want(D::Pending)),
            (10, ps(has(&[C]), UNREAD), &none, want(D::Production)),
            (11, vec![env(P, NONE), env(S, has(&[C])), env(S, has(e))], &none, want(D::Staging)),
            (12, ps(has(e), has(e)), &r, by(R)),
            (13, ps(has(&[C]), has(&[C])), &r, want(D::Production)),
            (14, ps(has(&[C]), has(&[C, R])), &r, want(D::Production)),
            (15, ps(has(&[C, R]), has(&[C, R])), &r, by(R)),
            (16, ps(has(e), has(&[C])), &r, want(D::Staging)),
            (17, ps(has(&[C, R]), has(&[C, R])), &rx, want(D::Merged)),
            (18, ps(has(&[C, R]), has(&[C, R, X])), &rx, want(D::Staging)),
            (19, ps(has(&[C, R, X]), has(&[C, R, X])), &rx, want(D::Production)),
            (20, ps(has(e), has(e)), &rx, want(D::Merged)),
            (21, ps(has(&[C, R, R2]), has(e)), &two_x, by(R2)),
            (22, vec![env(P, NONE)], &r, by(R)),
            (23, ps(UNREAD, NONE), &r, want(D::Pending)),
            (24, ps(has(&[R]), has(e)), &r, by(R)),
            (25, ps(has(e), has(e)), &two, by(R2)),
            (27, ps(UNREAD, has(e)), &none, want(D::Pending)),
            (28, ps(UNREAD, has(&[C])), &r, want(D::Staging)),
            (26, vec![env(P, has(e)), env(S, has(&[C])), env(S, UNREAD)], &none, want(D::Staging)),
        ];
        for (row, envs, reverts, expected) in table {
            let got = stage(id(C), &envs, reverts).map(|s| (s.delivery, s.reverted_by));
            assert_eq!(got, expected, "row {row}");
        }
    }

    #[test]
    fn counts_does_not_recurse_on_a_bad_row() {
        let circle = vec![rev(R, C), rev(C, R)];
        assert!(!counts(id(C), &|_| true, &circle));
        let long: Vec<Revert> = (2..=100_000).map(|n| rev(n, n - 1)).collect();
        // An even number of reverts above the first one cancels out; 99 999 is odd.
        assert!(!counts(id(1), &|_| true, &long));
        assert!(counts(id(2), &|_| true, &long));
    }
}
