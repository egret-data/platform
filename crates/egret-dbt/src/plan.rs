//! The plan of a change request: what its head would rebuild, from the diff of its dbt
//! `manifest.json` against the baseline's. Pure: bytes in, DTO out, so the same code serves the
//! CI `impact` check and the plan route.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use egret_dbt_api::*;
use serde_json::Value;

const BUILT: [&str; 3] = ["model", "seed", "snapshot"];

#[derive(Debug, Clone, PartialEq)]
struct Node {
    id: String,
    name: String,
    kind: String,
    checksum: String,
    materialized: Option<String>,
    unique_key: Option<Value>,
    contract: bool,
    public: bool,
    access: Option<String>,
    grain: Option<String>,
    columns: BTreeMap<String, Option<String>>,
}

pub struct Manifest {
    nodes: BTreeMap<String, Node>,
    children: BTreeMap<String, Vec<String>>,
    sources: BTreeMap<String, String>,
    exposures: Vec<(String, String, Option<String>, Vec<String>)>,
    /// What the selector reads (`selector.rs`); the plan never looks at these.
    parents: BTreeMap<String, Vec<String>>,
    graph: bool,
    tags: BTreeMap<String, Vec<String>>,
    paths: BTreeMap<String, String>,
}

/// The edges of `m` pointing the other way.
fn invert(m: Option<&BTreeMap<String, Vec<String>>>) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (from, tos) in m.into_iter().flatten() {
        for to in tos {
            out.entry(to.clone()).or_default().push(from.clone());
        }
    }
    out
}

/// Reads the parts of a dbt manifest the plan needs. A document that is not a manifest is an
/// error, so a corrupt baseline can never look like "nothing changed".
pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|_| "manifest.json is not JSON")?;
    let nodes_v = v
        .get("nodes")
        .and_then(Value::as_object)
        .ok_or("manifest.json has no nodes")?;
    let s = |x: &Value| x.as_str().map(str::to_string);
    let mut nodes = BTreeMap::new();
    for (id, n) in nodes_v {
        let kind = n
            .get("resource_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !BUILT.contains(&kind.as_str()) {
            continue;
        }
        let cfg = n.get("config").cloned().unwrap_or(Value::Null);
        let columns = n
            .get("columns")
            .and_then(Value::as_object)
            .map(|c| {
                c.iter()
                    .map(|(k, c)| (k.clone(), c.get("data_type").and_then(s)))
                    .collect()
            })
            .unwrap_or_default();
        nodes.insert(
            id.clone(),
            Node {
                id: id.clone(),
                name: n
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_string(),
                kind,
                checksum: n
                    .pointer("/checksum/checksum")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                materialized: cfg.get("materialized").and_then(s),
                unique_key: cfg.get("unique_key").filter(|u| !u.is_null()).cloned(),
                contract: cfg
                    .pointer("/contract/enforced")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                public: n.get("access").and_then(Value::as_str) == Some("public"),
                access: n.get("access").and_then(Value::as_str).map(str::to_string),
                grain: n
                    .pointer("/meta/grain")
                    .or_else(|| n.pointer("/config/meta/grain"))
                    .filter(|g| !g.is_null())
                    .map(|g| g.as_str().map_or_else(|| g.to_string(), str::to_string)),
                columns,
            },
        );
    }
    let edge_map = |key: &str| -> Option<BTreeMap<String, Vec<String>>> {
        v.get(key).and_then(Value::as_object).map(|m| {
            m.iter()
                .map(|(k, c)| {
                    (
                        k.clone(),
                        c.as_array()
                            .map(|a| a.iter().filter_map(s).collect())
                            .unwrap_or_default(),
                    )
                })
                .collect()
        })
    };
    let child_map = edge_map("child_map");
    let parent_map = edge_map("parent_map");
    // A manifest with neither has no graph: a selector that walks it must say so.
    let graph = child_map.is_some() || parent_map.is_some();
    // An older or trimmed manifest has one of the two: the other is it turned around.
    let children = child_map
        .clone()
        .unwrap_or_else(|| invert(parent_map.as_ref()));
    let sources = v
        .get("sources")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, x)| {
                    let f = |p: &str| x.get(p).and_then(Value::as_str).unwrap_or("").to_string();
                    (
                        k.clone(),
                        format!(
                            "{}.{}.{}.{}",
                            f("database"),
                            f("schema"),
                            f("identifier"),
                            f("loaded_at_field")
                        ),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let exposures = v
        .get("exposures")
        .and_then(Value::as_object)
        .map(|m| {
            m.values()
                .map(|e| {
                    (
                        e.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        e.get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        e.pointer("/owner/name")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        e.pointer("/depends_on/nodes")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(s).collect())
                            .unwrap_or_default(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let parents = parent_map.unwrap_or_else(|| invert(Some(&children)));
    let mut tags = BTreeMap::new();
    let mut paths = BTreeMap::new();
    for (id, n) in nodes_v {
        if !nodes.contains_key(id) {
            continue;
        }
        let list = n
            .get("tags")
            .and_then(Value::as_array)
            .or_else(|| n.pointer("/config/tags").and_then(Value::as_array))
            .map(|a| a.iter().filter_map(s).collect::<Vec<_>>())
            .unwrap_or_default();
        tags.insert(id.clone(), list);
        let path = n
            .get("original_file_path")
            .or_else(|| n.get("path"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        paths.insert(id.clone(), path);
    }
    Ok(Manifest {
        nodes,
        children,
        sources,
        exposures,
        parents,
        graph,
        tags,
        paths,
    })
}

impl Manifest {
    /// Models, seeds and snapshots the manifest holds.
    pub fn built(&self) -> usize {
        self.nodes.len()
    }

    /// `(unique_id, name)` of every model, seed and snapshot, by `unique_id`.
    pub(crate) fn built_nodes(&self) -> impl Iterator<Item = (&str, &str)> {
        self.nodes
            .values()
            .map(|n| (n.id.as_str(), n.name.as_str()))
    }

    /// Whether the manifest says how nodes depend on each other (`child_map` or `parent_map`).
    pub(crate) fn has_graph(&self) -> bool {
        self.graph
    }

    pub(crate) fn tags_of(&self, id: &str) -> &[String] {
        self.tags.get(id).map_or(&[], Vec::as_slice)
    }

    /// The file the node is defined in, relative to the project root; empty when unknown.
    pub(crate) fn path_of(&self, id: &str) -> &str {
        self.paths.get(id).map_or("", String::as_str)
    }

    /// Direct parents, sources and tests included.
    pub(crate) fn parents_of(&self, id: &str) -> &[String] {
        self.parents.get(id).map_or(&[], Vec::as_slice)
    }

    /// Direct children, tests and exposures included.
    pub(crate) fn children_of(&self, id: &str) -> &[String] {
        self.children.get(id).map_or(&[], Vec::as_slice)
    }
}

/// Why `head` breaks what `base` promised, if it does.
fn breaking(base: &Node, head: &Node) -> (DbtBreaking, Vec<String>) {
    let mut why = Vec::new();
    for (c, t) in &base.columns {
        match head.columns.get(c) {
            None => why.push(format!("column_removed:{c}")),
            Some(ht) => {
                if let (Some(a), Some(b)) = (t, ht) {
                    if a != b {
                        why.push(format!("type_changed:{c}"));
                    }
                }
            }
        }
    }
    if base.materialized != head.materialized {
        why.push("materialization_changed".into());
    }
    if base.unique_key != head.unique_key {
        why.push("unique_key_changed".into());
    }
    if head.contract && base.columns != head.columns {
        why.push("contract".into());
    }
    let b = if !why.is_empty() {
        DbtBreaking::Yes
    } else if base.columns.is_empty() || head.columns.is_empty() {
        DbtBreaking::Unknown
    } else {
        DbtBreaking::No
    };
    (b, why)
}

fn change<T: PartialEq + Clone + ToString>(a: &Option<T>, b: &Option<T>) -> Option<DbtValueChange> {
    (a != b).then(|| DbtValueChange {
        before: a.as_ref().map(ToString::to_string),
        after: b.as_ref().map(ToString::to_string),
    })
}

/// What changed between two manifests, model by model, with the sources that came or went.
/// Without a baseline every model is `added`. Models whose checksum, materialization, grain,
/// key, access or contract did not change are left out.
pub fn diff_manifests(
    head_sha: &str,
    baseline: Option<DbtCiBaseline>,
    base: Option<&Manifest>,
    head: &Manifest,
) -> DbtManifestDiff {
    let none = Manifest {
        nodes: BTreeMap::new(),
        children: BTreeMap::new(),
        sources: BTreeMap::new(),
        exposures: Vec::new(),
        parents: BTreeMap::new(),
        graph: false,
        tags: BTreeMap::new(),
        paths: BTreeMap::new(),
    };
    let b = base.unwrap_or(&none);
    let mut models = Vec::new();
    for (id, h) in &head.nodes {
        match b.nodes.get(id) {
            None => models.push(DbtManifestModelDiff {
                unique_id: id.clone(),
                name: h.name.clone(),
                change: DbtPlanChange::Added,
                columns_added: h.columns.keys().cloned().collect(),
                columns_removed: vec![],
                columns_changed: vec![],
                materialization: None,
                grain: None,
                unique_key: None,
                access: None,
                contract_changed: false,
                checksum_changed: false,
            }),
            Some(o) => {
                let d = DbtManifestModelDiff {
                    unique_id: id.clone(),
                    name: h.name.clone(),
                    change: DbtPlanChange::Modified,
                    columns_added: h
                        .columns
                        .keys()
                        .filter(|c| !o.columns.contains_key(*c))
                        .cloned()
                        .collect(),
                    columns_removed: o
                        .columns
                        .keys()
                        .filter(|c| !h.columns.contains_key(*c))
                        .cloned()
                        .collect(),
                    columns_changed: h
                        .columns
                        .iter()
                        .filter(|(c, t)| o.columns.get(*c).is_some_and(|ot| ot != *t))
                        .map(|(c, _)| c.clone())
                        .collect(),
                    materialization: change(&o.materialized, &h.materialized),
                    grain: change(&o.grain, &h.grain),
                    unique_key: change(
                        &o.unique_key.as_ref().map(Value::to_string),
                        &h.unique_key.as_ref().map(Value::to_string),
                    ),
                    access: change(&o.access, &h.access),
                    contract_changed: o.contract != h.contract
                        || (h.contract && o.columns != h.columns),
                    checksum_changed: o.checksum != h.checksum,
                };
                let any = d.checksum_changed
                    || d.contract_changed
                    || d.materialization.is_some()
                    || d.grain.is_some()
                    || d.unique_key.is_some()
                    || d.access.is_some()
                    || !d.columns_added.is_empty()
                    || !d.columns_removed.is_empty()
                    || !d.columns_changed.is_empty();
                if any {
                    models.push(d);
                }
            }
        }
    }
    for (id, o) in &b.nodes {
        if !head.nodes.contains_key(id) {
            models.push(DbtManifestModelDiff {
                unique_id: id.clone(),
                name: o.name.clone(),
                change: DbtPlanChange::Removed,
                columns_added: vec![],
                columns_removed: o.columns.keys().cloned().collect(),
                columns_changed: vec![],
                materialization: None,
                grain: None,
                unique_key: None,
                access: None,
                contract_changed: false,
                checksum_changed: false,
            });
        }
    }
    DbtManifestDiff {
        head_sha: head_sha.into(),
        baseline,
        models,
        sources_added: head
            .sources
            .keys()
            .filter(|k| !b.sources.contains_key(*k))
            .cloned()
            .collect(),
        sources_removed: b
            .sources
            .keys()
            .filter(|k| !head.sources.contains_key(*k))
            .cloned()
            .collect(),
    }
}

/// The change class a manifest diff implies (contract §3): a public model added or removed, a
/// source added, a grain or a contract changed make the change `model_extending`. Without both
/// manifests the plan cannot tell, so the class is `unknown` (the gate treats it as raised).
pub fn classify(
    head_sha: &str,
    base: Option<&Manifest>,
    head: Option<&Manifest>,
) -> DbtCrClassification {
    let (Some(base), Some(head)) = (base, head) else {
        return DbtCrClassification {
            class: DbtChangeClass::Unknown,
            reasons: vec![],
            computed_for_head: head_sha.into(),
            overridden_to: None,
        };
    };
    let d = diff_manifests(head_sha, None, Some(base), head);
    let mut reasons = Vec::new();
    for m in &d.models {
        let public_in = |x: &Manifest| x.nodes.get(&m.unique_id).is_some_and(|n| n.public);
        match m.change {
            DbtPlanChange::Added if public_in(head) => {
                reasons.push(format!("public_model_added:{}", m.name));
            }
            DbtPlanChange::Removed if public_in(base) => {
                reasons.push(format!("public_model_removed:{}", m.name));
            }
            DbtPlanChange::Modified => {
                if m.grain.is_some() {
                    reasons.push(format!("grain_changed:{}", m.name));
                }
                if m.contract_changed {
                    reasons.push(format!("contract_changed:{}", m.name));
                }
            }
            _ => {}
        }
    }
    for s in &d.sources_added {
        reasons.push(format!("source_added:{s}"));
    }
    DbtCrClassification {
        class: if reasons.is_empty() {
            DbtChangeClass::Minor
        } else {
            DbtChangeClass::ModelExtending
        },
        reasons,
        computed_for_head: head_sha.into(),
        overridden_to: None,
    }
}

/// What the head would rebuild against `base`. Without a baseline everything is `added`.
pub fn build_plan(
    head_sha: &str,
    baseline: Option<DbtCiBaseline>,
    base: Option<&Manifest>,
    head: &Manifest,
) -> DbtPlanDto {
    let empty = Manifest {
        nodes: BTreeMap::new(),
        children: BTreeMap::new(),
        sources: BTreeMap::new(),
        exposures: Vec::new(),
        parents: BTreeMap::new(),
        graph: false,
        tags: BTreeMap::new(),
        paths: BTreeMap::new(),
    };
    let base_m = base.unwrap_or(&empty);
    let mut models: Vec<DbtPlanModel> = Vec::new();
    let mut changed: Vec<&str> = Vec::new();
    for (id, h) in &head.nodes {
        let (change, brk, why) = match base_m.nodes.get(id) {
            None => (DbtPlanChange::Added, DbtBreaking::No, vec![]),
            Some(b) if b.checksum != h.checksum || b.materialized != h.materialized => {
                let (brk, why) = breaking(b, h);
                (DbtPlanChange::Modified, brk, why)
            }
            Some(_) => continue,
        };
        changed.push(id);
        models.push(DbtPlanModel {
            unique_id: id.clone(),
            name: h.name.clone(),
            resource_type: h.kind.clone(),
            change,
            materialization: h.materialized.clone(),
            breaking: brk,
            reasons: why,
            rebuild: true,
            downstream_count: 0,
            prod_last_duration_s: None,
        });
    }
    for (id, b) in &base_m.nodes {
        if head.nodes.contains_key(id) {
            continue;
        }
        let (brk, why) = if b.public {
            (DbtBreaking::Yes, vec!["public_model_removed".to_string()])
        } else {
            (DbtBreaking::No, vec![])
        };
        models.push(DbtPlanModel {
            unique_id: id.clone(),
            name: b.name.clone(),
            resource_type: b.kind.clone(),
            change: DbtPlanChange::Removed,
            materialization: b.materialized.clone(),
            breaking: brk,
            reasons: why,
            rebuild: false,
            downstream_count: 0,
            prod_last_duration_s: None,
        });
        // What still depends on a removed model in the head is affected by it too.
        for c in base_m.children.get(id).into_iter().flatten() {
            if head.nodes.contains_key(c) {
                changed.push(c);
            }
        }
    }
    // Downstream of every changed model, in the head's graph, built resources only.
    let mut via: BTreeMap<String, String> = BTreeMap::new();
    let mut count: BTreeMap<String, i32> = BTreeMap::new();
    for root in &changed {
        let root_name = head
            .nodes
            .get(*root)
            .map(|n| n.name.clone())
            .unwrap_or_default();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut q: VecDeque<&str> = VecDeque::from([*root]);
        while let Some(cur) = q.pop_front() {
            for c in head.children.get(cur).into_iter().flatten() {
                if !seen.insert(c.as_str()) {
                    continue;
                }
                q.push_back(c);
                if head.nodes.contains_key(c) && !changed.contains(&c.as_str()) {
                    via.entry(c.clone()).or_insert_with(|| root_name.clone());
                    *count.entry((*root).to_string()).or_default() += 1;
                }
            }
        }
    }
    for m in &mut models {
        m.downstream_count = *count.get(&m.unique_id).unwrap_or(&0);
    }
    let downstream: Vec<DbtPlanDownstream> = via
        .iter()
        .map(|(id, v)| DbtPlanDownstream {
            unique_id: id.clone(),
            name: head.nodes[id].name.clone(),
            via: v.clone(),
        })
        .collect();
    let affected: BTreeSet<&str> = changed
        .iter()
        .copied()
        .chain(via.keys().map(String::as_str))
        .collect();
    let exposures: Vec<DbtPlanExposure> = head
        .exposures
        .iter()
        .filter_map(|(name, kind, owner, deps)| {
            let d = deps.iter().find(|d| affected.contains(d.as_str()))?;
            let via_model = via
                .get(d)
                .cloned()
                .or_else(|| head.nodes.get(d).map(|n| n.name.clone()))
                .unwrap_or_default();
            Some(DbtPlanExposure {
                name: name.clone(),
                kind: kind.clone(),
                owner: owner.clone(),
                via: via_model,
            })
        })
        .collect();
    let mut sources_changed: Vec<String> = head
        .sources
        .iter()
        .filter(|(k, v)| base_m.sources.get(*k) != Some(*v))
        .map(|(k, _)| k.clone())
        .chain(
            base_m
                .sources
                .keys()
                .filter(|k| !head.sources.contains_key(*k))
                .cloned(),
        )
        .collect();
    sources_changed.sort();
    let n = |c: DbtPlanChange| models.iter().filter(|m| m.change == c).count() as i32;
    let summary = DbtPlanSummary {
        added: n(DbtPlanChange::Added),
        modified: n(DbtPlanChange::Modified),
        removed: n(DbtPlanChange::Removed),
        rebuild_total: (changed.len() + via.len()) as i32,
        downstream_total: via.len() as i32,
        breaking: models
            .iter()
            .filter(|m| m.breaking == DbtBreaking::Yes)
            .count() as i32,
        unknown_breaking: models
            .iter()
            .filter(|m| m.breaking == DbtBreaking::Unknown && m.change == DbtPlanChange::Modified)
            .count() as i32,
        exposures_affected: exposures.len() as i32,
    };
    DbtPlanDto {
        head_sha: head_sha.to_string(),
        baseline,
        summary,
        models,
        downstream,
        exposures,
        sources_changed,
        cost_estimate: None,
        classification: None,
        data_diff_summary: None,
    }
}

/// The lint check on a head manifest: errors fail the check, warnings do not. Rules: a model
/// declares a known materialization (error) and has a description (warning).
pub fn lint(manifest: &[u8]) -> Result<(i32, Vec<String>, Vec<String>), String> {
    let v: Value = serde_json::from_slice(manifest).map_err(|_| "manifest.json is not JSON")?;
    let nodes = v
        .get("nodes")
        .and_then(Value::as_object)
        .ok_or("manifest.json has no nodes")?;
    let (mut errors, mut warnings, mut models) = (Vec::new(), Vec::new(), 0);
    for n in nodes.values() {
        if n.get("resource_type").and_then(Value::as_str) != Some("model") {
            continue;
        }
        models += 1;
        let name = n.get("name").and_then(Value::as_str).unwrap_or("?");
        match n.pointer("/config/materialized").and_then(Value::as_str) {
            Some("table" | "view" | "incremental" | "ephemeral" | "materialized_view") | None => {}
            Some(other) => errors.push(format!("{name}: unknown materialization {other}")),
        }
        if n.get("description")
            .and_then(Value::as_str)
            .is_none_or(|d| d.trim().is_empty())
        {
            warnings.push(format!("{name}: no description"));
        }
    }
    Ok((models, errors, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest(models: Value, children: Value, exposures: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"nodes": models, "child_map": children,
            "exposures": exposures, "sources": {}}))
        .unwrap()
    }

    fn model(name: &str, sum: &str, cols: Value) -> Value {
        json!({"resource_type": "model", "name": name, "checksum": {"checksum": sum},
               "config": {"materialized": "table"}, "columns": cols, "description": "d"})
    }

    #[test]
    fn diff_finds_changes_downstream_exposures_and_breaking_columns() {
        let base = manifest(
            json!({"model.p.a": model("a", "1", json!({"id": {"data_type": "int"}, "x": {"data_type": "int"}})),
                   "model.p.b": model("b", "1", json!({})),
                   "model.p.gone": model("gone", "1", json!({})),
                   "test.p.t": {"resource_type": "test", "name": "t"}}),
            json!({"model.p.a": ["model.p.b", "test.p.t"]}),
            json!({}),
        );
        let head = manifest(
            json!({"model.p.a": model("a", "2", json!({"id": {"data_type": "text"}})),
                   "model.p.b": model("b", "1", json!({})),
                   "model.p.new": model("new", "1", json!({})),
                   "test.p.t": {"resource_type": "test", "name": "t"}}),
            json!({"model.p.a": ["model.p.b", "test.p.t"]}),
            json!({"e": {"name": "dash", "type": "dashboard", "owner": {"name": "ann"},
                         "depends_on": {"nodes": ["model.p.b"]}}}),
        );
        let (b, h) = (
            parse_manifest(&base).unwrap(),
            parse_manifest(&head).unwrap(),
        );
        let p = build_plan("a".repeat(40).as_str(), None, Some(&b), &h);
        assert_eq!(
            (p.summary.added, p.summary.modified, p.summary.removed),
            (1, 1, 1)
        );
        // a and new are rebuilt, and b (downstream of a); the test is not a model.
        assert_eq!(
            (p.summary.rebuild_total, p.summary.downstream_total),
            (3, 1)
        );
        let a = p.models.iter().find(|m| m.name == "a").unwrap();
        assert_eq!(a.breaking, DbtBreaking::Yes);
        assert!(a.reasons.contains(&"column_removed:x".to_string()));
        assert!(a.reasons.contains(&"type_changed:id".to_string()));
        assert_eq!(a.downstream_count, 1);
        assert_eq!(p.downstream[0].name, "b");
        assert_eq!(p.downstream[0].via, "a");
        assert_eq!(p.exposures.len(), 1);
        assert_eq!(p.exposures[0].via, "a");
        assert_eq!(p.summary.exposures_affected, 1);
    }

    #[test]
    fn without_a_baseline_everything_is_added_and_a_bad_manifest_is_refused() {
        let head = manifest(
            json!({"model.p.a": model("a", "1", json!({}))}),
            json!({}),
            json!({}),
        );
        let h = parse_manifest(&head).unwrap();
        let p = build_plan(&"b".repeat(40), None, None, &h);
        assert_eq!((p.summary.added, p.summary.rebuild_total), (1, 1));
        assert!(parse_manifest(b"not json").is_err());
        assert!(parse_manifest(b"{}").is_err());
    }

    #[test]
    fn an_unchanged_model_is_not_in_the_plan_and_undeclared_columns_are_unknown() {
        let base = manifest(
            json!({"model.p.a": model("a", "1", json!({})), "model.p.b": model("b", "1", json!({}))}),
            json!({}),
            json!({}),
        );
        let head = manifest(
            json!({"model.p.a": model("a", "2", json!({})), "model.p.b": model("b", "1", json!({}))}),
            json!({}),
            json!({}),
        );
        let p = build_plan(
            &"c".repeat(40),
            None,
            Some(&parse_manifest(&base).unwrap()),
            &parse_manifest(&head).unwrap(),
        );
        assert_eq!(p.models.len(), 1);
        assert_eq!(p.models[0].breaking, DbtBreaking::Unknown);
        assert_eq!(p.summary.unknown_breaking, 1);
    }

    #[test]
    fn lint_fails_on_an_unknown_materialization_and_only_warns_on_a_missing_description() {
        let m = serde_json::to_vec(&json!({"nodes": {
            "model.p.a": {"resource_type": "model", "name": "a", "description": "",
                          "config": {"materialized": "table"}},
            "model.p.b": {"resource_type": "model", "name": "b", "description": "x",
                          "config": {"materialized": "weird"}}}}))
        .unwrap();
        let (n, errors, warnings) = lint(&m).unwrap();
        assert_eq!((n, errors.len(), warnings.len()), (2, 1, 1));
    }

    fn pm(name: &str, access: &str, grain: Option<&str>, contract: bool) -> Value {
        let mut m = model(name, "1", json!({"id": {"data_type": "int"}}));
        m["access"] = json!(access);
        m["config"]["contract"] = json!({"enforced": contract});
        if let Some(g) = grain {
            m["meta"] = json!({"grain": g});
        }
        m
    }

    fn class_of(base: Value, head: Value, bsrc: Value, hsrc: Value) -> DbtCrClassification {
        let mk = |n: Value, s: Value| {
            parse_manifest(
                &serde_json::to_vec(&json!({"nodes": n, "child_map": {}, "sources": s})).unwrap(),
            )
            .unwrap()
        };
        classify("h", Some(&mk(base, bsrc)), Some(&mk(head, hsrc)))
    }

    #[test]
    fn classify_follows_the_contract() {
        let src = json!({"source.p.raw.o": {"database": "d", "schema": "s", "identifier": "o"}});
        let none = json!({});
        // nothing structural: minor, even with a new private model and a checksum change
        let mut a2 = pm("a", "protected", None, false);
        a2["checksum"] = json!({"checksum": "2"});
        let c = class_of(
            json!({"model.p.a": pm("a", "protected", None, false)}),
            json!({"model.p.a": a2, "model.p.b": pm("b", "protected", None, false)}),
            none.clone(),
            none.clone(),
        );
        assert_eq!(c.class, DbtChangeClass::Minor, "{:?}", c.reasons);
        // public added
        let c = class_of(
            json!({}),
            json!({"model.p.a": pm("a", "public", None, false)}),
            none.clone(),
            none.clone(),
        );
        assert_eq!(
            (c.class, c.reasons),
            (
                DbtChangeClass::ModelExtending,
                vec!["public_model_added:a".to_string()]
            )
        );
        // public removed
        let c = class_of(
            json!({"model.p.a": pm("a", "public", None, false)}),
            json!({}),
            none.clone(),
            none.clone(),
        );
        assert_eq!(c.reasons, vec!["public_model_removed:a"]);
        // grain changed
        let c = class_of(
            json!({"model.p.a": pm("a", "protected", Some("order"), false)}),
            json!({"model.p.a": pm("a", "protected", Some("customer"), false)}),
            none.clone(),
            none.clone(),
        );
        assert_eq!(c.reasons, vec!["grain_changed:a"]);
        // contract turned on
        let c = class_of(
            json!({"model.p.a": pm("a", "protected", None, false)}),
            json!({"model.p.a": pm("a", "protected", None, true)}),
            none.clone(),
            none.clone(),
        );
        assert_eq!(c.reasons, vec!["contract_changed:a"]);
        // source added
        let c = class_of(json!({}), json!({}), none.clone(), src);
        assert_eq!(c.reasons, vec!["source_added:source.p.raw.o"]);
    }

    #[test]
    fn classify_without_both_manifests_is_unknown() {
        let m = parse_manifest(br#"{"nodes": {}}"#).unwrap();
        assert_eq!(classify("h", None, Some(&m)).class, DbtChangeClass::Unknown);
        assert_eq!(classify("h", Some(&m), None).class, DbtChangeClass::Unknown);
        assert_eq!(
            classify("h", Some(&m), Some(&m)).class,
            DbtChangeClass::Minor
        );
    }
}
