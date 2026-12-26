//! Stale references (S4 spec §4.7, decision S4-9): filters, sort keys and column entries
//! of a tab that name a column no longer in the viewer's current schema.
//!
//! Reads never fail on them: the filter and sort compilers skip such entries and report
//! them, and `open` lists them with a `stale_refs` warning so a writer can **Fix** them
//! with a normal doc save. The server never rewrites a doc on read or refresh.
//!
//! [`collect_stale`] is a pure function of the tab spec, the described source columns and
//! the compiled calc plan, so the list can later be keyed by a data-source id instead of a
//! tab (grid-first redesign §5.2) without touching the read paths.

use std::collections::HashSet;

use egret_core::ColumnMeta;

use crate::calc::CalcPlan;
use crate::dto::{SheetTab, StaleKind, StaleRef, TabSource, TabWarning, TabWarningCode};

/// A compiled filter clause or sort plus the references the compiler skipped. Each skipped
/// [`StaleRef`] carries its kind, column and index; `tab` is empty and `label` is the column
/// id (the compiler does not know the tab), so the response list comes from
/// [`collect_stale`].
#[derive(Debug, Clone, PartialEq)]
pub struct Compiled<T> {
    pub value: T,
    pub stale: Vec<StaleRef>,
}

/// A reference the filter or sort compiler skipped at `index`.
pub(crate) fn skipped(kind: StaleKind, column: &str, index: usize) -> StaleRef {
    StaleRef {
        kind,
        tab: String::new(),
        column: column.to_string(),
        label: column.to_string(),
        index: Some(index as u32),
    }
}

/// Every stale reference of `tab`: filters, then sort keys, then `columns[]` entries, then
/// `order[]` entries not already listed from `columns[]`, then `frozen` when it is past the
/// visible columns left. `cols` are the source columns as described for the viewer (a
/// masked or hidden column is still there; a column-level deny is not). Ids match exactly:
/// `region` and `Region` are two columns.
///
/// A filter or sort key is stale when it names neither a source column nor a calculated
/// column of `calc` (a `broken` calculated column is still a column: S2 behaviour). A
/// `columns[]`/`order[]` entry is stale when it names neither a source column nor a
/// calculated column of the doc.
pub fn collect_stale(tab: &SheetTab, cols: &[ColumnMeta], calc: &CalcPlan) -> Vec<StaleRef> {
    let source: HashSet<&str> = cols.iter().map(|c| c.name.as_str()).collect();
    let calc_types = calc.calc_types();
    let readable = |id: &str| source.contains(id) || calc_types.contains_key(id);
    let in_doc = |id: &str| source.contains(id) || tab.calculated.iter().any(|c| c.id == id);
    let label = |id: &str| {
        tab.columns
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.label.clone())
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| id.to_string())
    };
    let entry = |kind, id: &str, index: Option<usize>| StaleRef {
        kind,
        tab: tab.key.clone(),
        column: id.to_string(),
        label: label(id),
        index: index.map(|i| i as u32),
    };

    let mut out = Vec::new();
    for (i, f) in tab.filters.iter().enumerate() {
        if !readable(&f.column) {
            out.push(entry(StaleKind::Filter, &f.column, Some(i)));
        }
    }
    for (i, s) in tab.sort.iter().enumerate() {
        if !readable(&s.column) {
            out.push(entry(StaleKind::Sort, &s.column, Some(i)));
        }
    }
    let mut listed: HashSet<&str> = HashSet::new();
    for (j, c) in tab.columns.iter().enumerate() {
        if !in_doc(&c.id) && listed.insert(c.id.as_str()) {
            out.push(entry(StaleKind::Column, &c.id, Some(j)));
        }
    }
    for id in &tab.order {
        if !in_doc(id) && listed.insert(id.as_str()) {
            out.push(entry(StaleKind::Column, id, None));
        }
    }
    // Shown columns: every source column and every calculated column, less hidden ones.
    let hidden = |id: &str| tab.columns.iter().any(|c| c.id == id && c.hidden);
    let shown = cols
        .iter()
        .map(|c| c.name.as_str())
        .chain(
            tab.calculated
                .iter()
                .map(|c| c.id.as_str())
                .filter(|id| !source.contains(id)),
        )
        .filter(|id| !hidden(id))
        .count();
    if tab.frozen.columns as usize > shown {
        // The client clamps `frozen` to the columns left; the doc keeps its value.
        out.push(StaleRef {
            kind: StaleKind::Frozen,
            tab: tab.key.clone(),
            column: String::new(),
            label: String::new(),
            index: Some(shown as u32),
        });
    }
    out
}

/// The `stale_refs` warning for `stale`, or `None` when there is nothing stale.
pub fn warning(tab: &SheetTab, stale: &[StaleRef]) -> Option<TabWarning> {
    if stale.is_empty() {
        return None;
    }
    let source = match &tab.source {
        Some(TabSource::Table { schema, table, .. }) => format!("{schema}.{table}"),
        _ => "the source".to_string(),
    };
    let message = if stale.len() == 1 {
        format!("1 setting refers to a column that is no longer in {source}.")
    } else {
        format!(
            "{} settings refer to columns that are no longer in {source}.",
            stale.len()
        )
    };
    Some(TabWarning {
        code: TabWarningCode::StaleRefs,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{
        CalcColumn, ColumnFormat, FilterOp, FilterSpec, FrozenConfig, SortDir, SortSpec, TabColumn,
        TabKind,
    };
    use uuid::Uuid;

    fn col(name: &str) -> ColumnMeta {
        ColumnMeta {
            name: name.into(),
            ty: "varchar".into(),
        }
    }

    fn filter(column: &str) -> FilterSpec {
        FilterSpec {
            column: column.into(),
            op: FilterOp::Eq,
            values: Some(vec!["N".into()]),
        }
    }

    fn tab_col(id: &str, hidden: bool) -> TabColumn {
        TabColumn {
            id: id.into(),
            label: None,
            hidden,
            width: 100,
            format: ColumnFormat::General,
        }
    }

    fn tab() -> SheetTab {
        SheetTab {
            key: "t1".into(),
            name: "Orders".into(),
            kind: TabKind::Data,
            source: Some(TabSource::Table {
                database_id: Uuid::nil(),
                catalog: "iceberg".into(),
                schema: "sales".into(),
                table: "orders".into(),
            }),
            calculated: Vec::new(),
            content: None,
            viz: None,
            objects: Vec::new(),
            columns: Vec::new(),
            order: Vec::new(),
            frozen: FrozenConfig::default(),
            sort: Vec::new(),
            filters: Vec::new(),
        }
    }

    fn cols() -> Vec<ColumnMeta> {
        vec![col("amount"), col("name")]
    }

    fn stale(t: &SheetTab) -> Vec<StaleRef> {
        collect_stale(t, &cols(), &CalcPlan::bare("t", &cols()))
    }

    fn kinds(s: &[StaleRef]) -> Vec<(StaleKind, &str, Option<u32>)> {
        s.iter()
            .map(|r| (r.kind, r.column.as_str(), r.index))
            .collect()
    }

    #[test]
    fn a_dropped_filter_and_sort_column_are_listed_with_their_index() {
        let mut t = tab();
        t.filters = vec![filter("region")];
        t.sort = vec![SortSpec {
            column: "region".into(),
            dir: SortDir::Desc,
        }];
        let s = stale(&t);
        assert_eq!(
            kinds(&s),
            vec![
                (StaleKind::Filter, "region", Some(0)),
                (StaleKind::Sort, "region", Some(0)),
            ]
        );
        assert!(s.iter().all(|r| r.tab == "t1" && r.label == "region"));
    }

    #[test]
    fn two_filters_the_first_stale_reports_index_zero_only() {
        let mut t = tab();
        t.filters = vec![filter("region"), filter("name")];
        assert_eq!(
            kinds(&stale(&t)),
            vec![(StaleKind::Filter, "region", Some(0))]
        );
    }

    #[test]
    fn a_column_renamed_by_case_is_stale() {
        let mut t = tab();
        t.filters = vec![filter("region")];
        let renamed = vec![col("amount"), col("Region")];
        let s = collect_stale(&t, &renamed, &CalcPlan::bare("t", &renamed));
        assert_eq!(kinds(&s), vec![(StaleKind::Filter, "region", Some(0))]);
    }

    #[test]
    fn a_hidden_or_masked_column_is_not_stale() {
        // Both are still described for the viewer; masking does not drop a column.
        let mut t = tab();
        t.columns = vec![tab_col("name", true)];
        t.filters = vec![filter("name")];
        t.sort = vec![SortSpec {
            column: "amount".into(),
            dir: SortDir::Asc,
        }];
        assert!(stale(&t).is_empty());
    }

    #[test]
    fn a_broken_calc_column_is_not_stale() {
        let mut t = tab();
        t.calculated = vec![CalcColumn {
            id: "c1".into(),
            name: "Broken".into(),
            formula: "=[region]*2".into(),
        }];
        t.filters = vec![filter("c1")];
        t.columns = vec![tab_col("c1", false)];
        let plan = crate::calc::plan(&crate::calc::CalcInput {
            tab: &t,
            from_clause: "t",
            columns: &cols(),
            database: "db",
            lookups: &[],
            engine: egret_query_api::Engine::Trino,
            now: crate::calc::now_context(chrono::Utc::now()),
            max_calc_columns: 50,
        });
        assert!(
            plan.calcs[0].error.is_some(),
            "the formula reads a dropped column"
        );
        assert!(collect_stale(&t, &cols(), &plan).is_empty());
    }

    #[test]
    fn a_stale_column_entry_with_a_format_is_listed_once_with_its_label() {
        let mut t = tab();
        let mut c = tab_col("region", false);
        c.label = Some("Region".into());
        c.format = ColumnFormat::Percent { decimals: 1 };
        t.columns = vec![tab_col("amount", false), c];
        t.order = vec!["region".into(), "gone".into(), "amount".into()];
        let s = stale(&t);
        assert_eq!(
            kinds(&s),
            vec![
                (StaleKind::Column, "region", Some(1)),
                (StaleKind::Column, "gone", None),
            ]
        );
        assert_eq!(s[0].label, "Region");
    }

    #[test]
    fn frozen_past_the_visible_columns_is_listed_with_the_clamp() {
        let mut t = tab();
        t.frozen = FrozenConfig { columns: 3 };
        let s = stale(&t);
        assert_eq!(kinds(&s), vec![(StaleKind::Frozen, "", Some(2))]);
        t.frozen = FrozenConfig { columns: 2 };
        assert!(stale(&t).is_empty());
        // A hidden column does not count as visible.
        t.columns = vec![tab_col("name", true)];
        assert_eq!(kinds(&stale(&t)), vec![(StaleKind::Frozen, "", Some(1))]);
    }

    #[test]
    fn the_warning_counts_the_refs_and_names_the_table() {
        let mut t = tab();
        t.filters = vec![filter("region"), filter("zone")];
        let w = warning(&t, &stale(&t)).unwrap();
        assert_eq!(w.code, TabWarningCode::StaleRefs);
        assert_eq!(
            w.message,
            "2 settings refer to columns that are no longer in sales.orders."
        );
        assert!(warning(&t, &[]).is_none());
    }
}
