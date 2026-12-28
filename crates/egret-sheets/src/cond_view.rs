//! What a table's rules set on the rows of one window (G7b B4).
//!
//! Each row's colours need that row only, as the engine gave it to this viewer. The ends of a
//! colour scale need every row: they are read by one statement for all scales of the table, as
//! the viewer, at the snapshot and under the filters of the window, so they never tell of a row
//! the viewer cannot see. They are kept per viewer and session for [`DEFAULT_LIFT_TTL`]; every
//! window checks the viewer's right to the source and their mask flags again before it uses them.
//!
//! A table without rules costs nothing here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egret_core::WorkspaceContext;
use egret_query_api::{quote_ident, Engine, Limits, Param};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use uuid::Uuid;

use crate::calc::{self, CalcPlan, LookupSource};
use crate::cond_dto::{CondSkipReason, WindowCond};
use crate::dto::{Cell, ColumnMeta, ColumnType, SheetObject, SheetTab, WorkbookDoc};
use crate::routes_workbook::SheetsApiState;
use crate::sheet::cache::DEFAULT_LIFT_TTL;
use crate::sheet::cond::{matches, scale_ends, CondRule, CondTarget, CondWhen, ScaleEnds};
use crate::sheet::cond_cells::{scale_style, skips, Painted, Seen};
use crate::source::ResolvedSource;
use crate::tab;
use crate::viz::cache::Clock;
use crate::window::{base_type, cell_for};

/// How long a window waits for the ends of a scale, from its start; after that the rows come
/// without it (`too_slow`) and the ends are there for the next one.
pub const SCALE_WAIT: Duration = Duration::from_secs(2);
const SCALE_TIMEOUT: Duration = Duration::from_secs(30);
/// Statements for ends one viewer may have at the engine; past it a scale is `too_slow`.
const AT_ONCE: usize = 2;

/// Whose ends, and of what. The statement holds the snapshot, the filters and the columns.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    viewer: Uuid,
    workspace: Uuid,
    database: Uuid,
    session: String,
    sql: String,
    params: String,
}

/// The lowest and highest number per column; `None` for a column without one.
type Ends = Arc<Vec<Option<(f64, f64)>>>;

#[derive(Debug, Clone)]
enum State {
    Loading,
    Ready(Ends),
    Failed,
}

struct Kept {
    at: Instant,
    state: watch::Receiver<State>,
}

pub struct ScaleMemo {
    wait: Duration,
    now: Clock,
    kept: Mutex<HashMap<Key, Kept>>,
}

impl Default for ScaleMemo {
    fn default() -> Self {
        Self::new(SCALE_WAIT, Arc::new(Instant::now))
    }
}

impl ScaleMemo {
    const CAP: usize = 5_000;

    /// Tests set the wait and move the time by hand.
    pub fn new(wait: Duration, now: Clock) -> Self {
        Self {
            wait,
            now,
            kept: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Kept>> {
        self.kept.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The ends for `key`: kept, on their way, or asked now with `ask`. `None` when the viewer
    /// has too many on their way.
    fn get(
        &self,
        key: Key,
        ask: impl FnOnce(watch::Sender<State>),
    ) -> Option<watch::Receiver<State>> {
        let now = (self.now)();
        let mut g = self.lock();
        let fresh = |k: &Kept| {
            now.saturating_duration_since(k.at) < DEFAULT_LIFT_TTL
                && !matches!(*k.state.borrow(), State::Failed)
        };
        if let Some(k) = g.get(&key).filter(|k| fresh(k)) {
            return Some(k.state.clone());
        }
        let loading = |(k, v): &(&Key, &Kept)| {
            let on_its_way = matches!(*v.state.borrow(), State::Loading);
            k.viewer == key.viewer && on_its_way && v.state.has_changed().is_ok()
        };
        if g.iter().filter(loading).count() >= AT_ONCE {
            return None;
        }
        if g.len() >= Self::CAP {
            g.retain(|_, k| fresh(k));
            if g.len() >= Self::CAP {
                g.clear();
            }
        }
        let (tx, state) = watch::channel(State::Loading);
        let kept = Kept {
            at: now,
            state: state.clone(),
        };
        g.insert(key, kept);
        drop(g);
        ask(tx);
        Some(state)
    }
}

/// The rules of table `id` as they are stored now; none for a data tab.
pub(crate) fn rules_of<'a>(doc: &'a WorkbookDoc, id: &str) -> &'a [CondRule] {
    let objects = doc.tabs.iter().flat_map(|t| &t.objects);
    let mut tables = objects.filter_map(|o| match o {
        SheetObject::Table {
            id: own,
            cond_formats,
            ..
        } if own == id => Some(cond_formats.as_slice()),
        _ => None,
    });
    tables.next().unwrap_or_default()
}

/// A window's rules before its rows are there.
pub(crate) struct TableView {
    rules: Vec<CondRule>,
    /// Per rule: the places of its columns in a row, or why it does not run.
    plans: Vec<Result<Vec<usize>, CondSkipReason>>,
    /// Places of the columns whose ends are read, in the statement's order.
    scaled: Vec<usize>,
    ends: Option<watch::Receiver<State>>,
    until: tokio::time::Instant,
}

/// What a window reads.
pub(crate) struct Window<'a> {
    pub tab: &'a SheetTab,
    pub src: &'a ResolvedSource,
    pub columns: &'a [egret_core::ColumnMeta],
    pub calc: &'a CalcPlan,
    /// With their mask flags.
    pub lookups: &'a [LookupSource],
    pub session: Option<&'a str>,
}

/// Per rule, the places of its columns in a row of `metas`, or why it does not run for the
/// viewer: it names a column that is masked, one that is not there, or one that is all errors
/// because what it reads could not be read. Columns the author hid are left out.
fn plan(
    rules: &[CondRule],
    metas: &[ColumnMeta],
    hidden: &BTreeSet<&str>,
) -> Vec<Result<Vec<usize>, CondSkipReason>> {
    let one = |rule: &CondRule| {
        let CondTarget::Columns { columns } = &rule.target else {
            return Err(CondSkipReason::SourceUnavailable);
        };
        let found: Vec<Option<usize>> = columns
            .iter()
            .map(|c| metas.iter().position(|m| m.id == *c))
            .collect();
        let known = || found.iter().flatten().map(|i| &metas[*i]);
        if known().any(|m| m.masked == Some(true)) {
            return Err(CondSkipReason::Masked);
        }
        if found.contains(&None) || known().any(|m| m.error.is_some()) {
            return Err(CondSkipReason::SourceUnavailable);
        }
        let shown = found.into_iter().flatten();
        let shown: BTreeSet<usize> = shown
            .filter(|i| !hidden.contains(metas[*i].id.as_str()))
            .collect();
        Ok(shown.into_iter().collect())
    };
    rules.iter().map(one).collect()
}

/// `min` and `max` of each scaled column, over the rows of the window's relation and filters.
fn ends_sql(engine: Engine, from: &str, filters: &str, columns: &[(String, &str)]) -> String {
    let mut list = Vec::new();
    for (name, ty) in columns {
        let c = quote_ident(engine, name);
        // One NaN or infinity would be the end of the whole column.
        let float = matches!(base_type(ty).as_str(), "double" | "real" | "float");
        let only = if float && engine == Engine::Trino {
            format!(" FILTER (WHERE is_finite({c}))")
        } else {
            String::new()
        };
        list.push(format!("min({c}){only}, max({c}){only}"));
    }
    let filters = match filters {
        "" => String::new(),
        f => format!(" WHERE ({f})"),
    };
    format!("SELECT {} FROM {from}{filters}", list.join(", "))
}

/// Works out which rules run for the viewer and asks for the ends their scales need. `None`: the
/// table has no rule, and nothing was asked.
pub(crate) async fn begin(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    rules: &[CondRule],
    w: Window<'_>,
) -> Option<TableView> {
    if rules.is_empty() {
        return None;
    }
    let memo = &st.sheets.scales;
    let until = tokio::time::Instant::now() + memo.wait;
    let names: Vec<String> = w.columns.iter().map(|c| c.name.clone()).collect();
    let masked = crate::mask::flags(&st.db.pool, ctx, w.src, &names).await;
    let metas = w.calc.open_columns(w.tab, &masked, w.lookups);
    let hidden = w.tab.columns.iter().filter(|c| c.hidden);
    let hidden: BTreeSet<&str> = hidden.map(|c| c.id.as_str()).collect();
    let plans = plan(rules, &metas, &hidden);
    let is_scale = |r: &CondRule| matches!(r.when, CondWhen::Scale { .. });
    let scaled: BTreeSet<usize> = rules
        .iter()
        .zip(&plans)
        .filter(|(r, _)| is_scale(r))
        .flat_map(|(_, p)| p.iter().flatten().copied())
        .filter(|i| matches!(metas[*i].ty, ColumnType::N | ColumnType::D | ColumnType::Ts))
        .collect();
    let mut view = TableView {
        rules: rules.to_vec(),
        plans,
        scaled: scaled.into_iter().collect(),
        ends: None,
        until,
    };
    if view.scaled.is_empty() {
        return Some(view);
    }
    let Ok(plan) = tab::plan_tab(w.tab, w.calc, w.columns, None) else {
        // The window itself fails the same way.
        return Some(view);
    };
    let n = w.columns.len();
    let columns: Vec<(String, &str)> = view
        .scaled
        .iter()
        .map(|i| match i.checked_sub(n) {
            None => (w.columns[*i].name.clone(), w.columns[*i].ty.as_str()),
            Some(k) => {
                let c = &w.calc.calcs[k];
                (calc::value_alias(&c.id), c.engine_ty.as_str())
            }
        })
        .collect();
    let types: Vec<String> = columns.iter().map(|c| c.1.to_string()).collect();
    let filters = plan.resolved.filter_sql().unwrap_or_default();
    let sql = ends_sql(w.src.engine, &w.calc.relation, filters, &columns);
    let params = plan.resolved.filters.params;
    let key = Key {
        viewer: ctx.principal.user_id.0,
        workspace: ctx.workspace_id.0,
        database: w.src.database_id,
        // The token itself is never kept.
        session: hex::encode(Sha256::digest(w.session.unwrap_or_default())),
        sql: sql.clone(),
        params: format!("{params:?}"),
    };
    let (exec, database, viewer) = (st.exec.clone(), w.src.database_id, ctx.principal.user_id);
    let ws = ctx.workspace_id.0;
    view.ends = memo.get(key, move |done| {
        tokio::spawn(async move {
            let answer = ask(&*exec, ws, database, viewer, &sql, &params, &types).await;
            let _ = done.send(answer.map_or(State::Failed, State::Ready));
        });
    });
    Some(view)
}

async fn ask(
    exec: &dyn egret_query_api::QueryExecPort,
    ws: Uuid,
    database: Uuid,
    viewer: egret_core::UserId,
    sql: &str,
    params: &[Param],
    types: &[String],
) -> Option<Ends> {
    let limits = Limits {
        max_rows: 1,
        timeout: SCALE_TIMEOUT,
    };
    let run = async {
        match params {
            [] => exec.execute_as(ws, database, viewer, sql, limits).await,
            p => {
                exec.execute_as_with_params(ws, database, viewer, sql, p, limits)
                    .await
            }
        }
    };
    let row = match tokio::time::timeout(SCALE_TIMEOUT, run).await {
        Ok(Ok(r)) => r.rows.into_iter().next()?,
        // The engine's words may quote a value: they are not logged.
        _ => {
            tracing::warn!("sheets: the ends of a colour scale could not be read");
            return None;
        }
    };
    let number = |i: usize, ty: &str| Seen::of(&cell_for(ty, row.get(i)?)).number();
    let ends = types.iter().enumerate();
    let ends = ends.map(|(i, ty)| Some((number(2 * i, ty)?, number(2 * i + 1, ty)?)));
    Some(Arc::new(ends.collect()))
}

impl TableView {
    /// What the rules set on `rows`, once the ends are there or the wait is over.
    pub(crate) async fn finish(mut self, rows: &[Vec<Cell>]) -> WindowCond {
        let state = match &mut self.ends {
            None => None,
            Some(rx) => {
                let ready = rx.wait_for(|s| !matches!(s, State::Loading));
                match tokio::time::timeout_at(self.until, ready).await {
                    Ok(Ok(s)) => Some(s.clone()),
                    Ok(Err(_)) => Some(State::Failed),
                    Err(_) => Some(State::Loading),
                }
            }
        };
        // Asked for nothing although there is a scale to paint: too many are on their way.
        let state = state.unwrap_or(State::Loading);
        self.paint(rows, &state)
    }

    fn paint(self, rows: &[Vec<Cell>], state: &State) -> WindowCond {
        let Self {
            rules,
            plans,
            scaled,
            ..
        } = self;
        let mut reasons = Vec::with_capacity(rules.len());
        // By column: the rules that may colour it, a scale with its ends there.
        let mut by_column: BTreeMap<usize, Vec<(usize, Option<ScaleEnds>)>> = BTreeMap::new();
        for (i, (rule, plan)) in rules.iter().zip(plans).enumerate() {
            let columns = match plan {
                Ok(c) => c,
                Err(why) => {
                    reasons.push(Some(why));
                    continue;
                }
            };
            let is_scale = matches!(rule.when, CondWhen::Scale { .. });
            let mut why = None;
            for c in columns {
                let ends = match (is_scale, scaled.iter().position(|x| *x == c), state) {
                    (false, ..) => None,
                    // Text and the like have no number to colour.
                    (true, None, _) => continue,
                    (true, Some(_), State::Loading) => {
                        why = Some(CondSkipReason::TooSlow);
                        continue;
                    }
                    (true, Some(_), State::Failed) => {
                        why = Some(CondSkipReason::SourceUnavailable);
                        continue;
                    }
                    (true, Some(at), State::Ready(all)) => {
                        let Some((lo, hi)) = all[at] else { continue };
                        match scale_ends(&rule.when, &[lo, hi]) {
                            Some(ends) => Some(ends),
                            None => continue,
                        }
                    }
                };
                by_column.entry(c).or_default().push((i, ends));
            }
            reasons.push(why);
        }
        let mut out = Painted::default();
        let mut known = HashMap::new();
        for (r, row) in rows.iter().enumerate() {
            for (c, on) in &by_column {
                let Some(cell) = row.get(*c) else { continue };
                let value = Seen::of(cell);
                let hits = on.iter().filter_map(|(i, ends)| {
                    let rule = &rules[*i];
                    let style = match ends {
                        Some(ends) => scale_style(&rule.when, ends, &value)?,
                        None if matches(&rule.when, &value.value()) => {
                            rule.style.clone().unwrap_or_default()
                        }
                        None => return None,
                    };
                    Some((style, rule.stop))
                });
                out.add((r as u32, *c as u32), hits, &mut known);
            }
        }
        WindowCond {
            styles: out.styles,
            cells: out.cells,
            skipped: skips(&rules, reasons),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view(rules: serde_json::Value, scaled: Vec<usize>) -> TableView {
        let rules: Vec<CondRule> = serde_json::from_value(rules).unwrap();
        TableView {
            plans: rules.iter().map(|_| Ok(vec![0])).collect(),
            rules,
            scaled,
            ends: None,
            until: tokio::time::Instant::now(),
        }
    }

    /// A decimal wider than a double compares digit by digit; one distinct value takes the
    /// colour of the minimum.
    #[tokio::test]
    async fn wide_decimals_and_one_distinct_value() {
        let n = |v: &str| vec![Cell::N { v: v.into() }];
        let rows = [n("12345678901234567890.12"), n("12345678901234567890.11")];
        let on = json!({ "kind": "columns", "columns": ["a"] });
        let wide = json!([{ "id": "w", "target": on, "style": { "b": true }, "when":
            { "kind": "number", "op": "gt", "a": "12345678901234567890.11" } }]);
        let out = view(wide, vec![]).paint(&rows, &State::Loading);
        assert_eq!(out.cells, [[0, 0, 0]]);
        let scale = json!([{ "id": "s", "target": on, "when": { "kind": "scale",
            "min": { "kind": "min", "color": "#000000" },
            "max": { "kind": "max", "color": "#ffffff" } } }]);
        let ends = State::Ready(Arc::new(vec![Some((5.0, 5.0))]));
        let out = view(scale.clone(), vec![0]).paint(&[n("5"), n("5.0")], &ends);
        assert_eq!(out.styles[0].fill.as_deref(), Some("#000000"));
        assert_eq!(out.cells, [[0, 0, 0], [1, 0, 0]]);
        // A column without a number has no ends.
        let none = State::Ready(Arc::new(vec![None]));
        let out = view(scale, vec![0]).paint(&[vec![Cell::Null]], &none);
        assert!(out.cells.is_empty() && out.skipped.is_empty());
    }

    #[test]
    fn the_statement_reads_every_row_of_the_relation_and_quotes_names() {
        let columns = [
            ("a\"b".to_string(), "double"),
            ("n".to_string(), "decimal(38, 2)"),
        ];
        assert_eq!(
            ends_sql(Engine::Trino, "\"t\"", "\"n\" > ?", &columns),
            "SELECT min(\"a\"\"b\") FILTER (WHERE is_finite(\"a\"\"b\")), \
             max(\"a\"\"b\") FILTER (WHERE is_finite(\"a\"\"b\")), min(\"n\"), max(\"n\") \
             FROM \"t\" WHERE (\"n\" > ?)"
        );
    }
}
