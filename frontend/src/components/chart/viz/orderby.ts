import type { AnyChartParams, ChartOrderBy, QuerySpec } from "@/api/charts";
import type { SharedQueryState, VizDescriptor } from "./types";

const same = (a: ChartOrderBy, b: ChartOrderBy) => a.field === b.field && a.desc === b.desc;

/** A field name no dataset can produce, used only to ask a descriptor a yes/no question. */
const PROBE = "__orderby_probe__";

const NO_SHARED: SharedQueryState = { filters: [], rowLimit: 1000, temporalUnits: {}, orderby: [] };

/**
 * The fields a sort may name, derived from the SPEC THE DESCRIPTOR BUILDS rather than from the
 * dataset's column list — `orderby_sql` (crates/egret-bi/src/chartquery.rs) resolves a field as a
 * metric, then as a dimension **of this spec**, then as a raw column, and answers anything else
 * with a 400. Offering the dataset's columns would let a user pick one the query rejects.
 *
 * Aggregate and raw-records specs take different arms of that function and are kept apart here:
 *
 * - **Raw records** (`metrics` empty): the spec's `columns`, resolved by the third arm.
 * - **Aggregate**: its `dimensions` and `metrics`, and NOT its `columns`. `chartquery::build`'s
 *   aggregate branch never reads `columns`, so a raw column would resolve through `find_column`
 *   into an `ORDER BY` that appears in no `GROUP BY` — an engine error rather than a clean 400.
 *   No descriptor emits both today (the table's `buildSpec` blanks `columns` when it aggregates),
 *   so this is a guard on the derivation, not a live bug.
 * - **An aggregate with no breakout** is one row. Nothing to order, so nothing is offered and the
 *   control does not render — an inert control is worse than an absent one.
 */
export function sortableFields(spec: QuerySpec): string[] {
  if (spec.boxplot) return [spec.boxplot.category];
  const fields = spec.metrics.length > 0
    ? (spec.dimensions.length === 0 ? [] : [...spec.dimensions, ...spec.metrics])
    : spec.columns;
  return [...new Set(fields)];
}

/**
 * Whether this descriptor honours an authored sort at all — asked OF THE DESCRIPTOR, by building a
 * spec with a sentinel clause and looking for it, rather than kept as a list of viz keys here that
 * a new descriptor would have to remember to join.
 *
 * Smartscalar is the one that answers no, and deliberately — and the reason is STRONGER since the
 * comparisons work, not weaker. It used to be that `SmartScalarChart` read the last two usable rows
 * as "this period" and "the one before". It no longer does: `trend-comparison.ts` searches for the
 * row whose DATE is one period back. That search walks backwards and stops the moment a candidate
 * is older than the target, which is only sound because the rows arrive in ascending dimension
 * order — so the order is now a documented precondition of the search rather than an implicit
 * property of "the last two". Under an authored `revenue DESC` a trend would still draw a number
 * and a "vs previous month" caption, both computed from rows that are neither, with nothing on
 * screen to say so. So the control is not offered there — an absent control beats a silently wrong
 * number.
 */
export function honoursOrderby(descriptor: VizDescriptor<never>, config: never): boolean {
  const probed = descriptor.buildSpec(config, { ...NO_SHARED, orderby: [{ field: PROBE, desc: false }] });
  return probed.orderby.some((o) => o.field === PROBE);
}

/**
 * Whether this descriptor's query reads the shared Row limit at all — asked of the descriptor the
 * same way `honoursOrderby` is, by building a spec with a limit no default could produce and
 * looking for it. Big number, Progress and Gauge answer no: their query is one aggregate row
 * (`row_limit: 1`, `fieldDescriptor`'s `oneRow`) whatever the box says, so the editor does not
 * offer a box with nothing to act on (KI-051).
 */
export function honoursRowLimit(descriptor: VizDescriptor<never>, config: never): boolean {
  const probe = 7_919;
  return descriptor.buildSpec(config, { ...NO_SHARED, rowLimit: probe }).row_limit === probe;
}

/**
 * Recovers the sort the chart's AUTHOR asked for from a stored spec, which is not the same thing as
 * the spec's `orderby`.
 *
 * A stored `orderby` is the sum of two clauses: what the author wrote, and what the descriptor
 * derived (the cartesian family's ascending-by-breakout, from PR #394). Metabase never has to tell
 * them apart — MBQL stores only the author's `order-by` and its query processor adds the implicit
 * breakout clause at run time, every run, discarding it again. egret stores the built spec, so both
 * arrive together and hydrating them wholesale into the editor's shared state would make the
 * derived one editable, permanent, and eventually WRONG:
 *
 *   a new bar chart broken out by `category` saves `orderby: [category ASC]` with nothing authored;
 *   reopen it, change the x-axis to `state`, and the spec becomes `[category ASC, state ASC]` —
 *   `category` is no longer a dimension, and `orderby_sql` answers 400 `unknown order-by field`.
 *
 * So the derived clauses are subtracted back out: the author's sort is the shortest prefix of the
 * stored one that the descriptor rebuilds the whole stored list from (see the loop below). The
 * round-trip is stable — save re-derives the tail, load strips it again — and a sort that only
 * looks derived (`category ASC` written by hand on a bar chart, whose default is exactly that) is
 * dropped and re-derived identically, which is a difference nothing can observe.
 */
export function authoredOrderby(
  params: AnyChartParams,
  descriptor: VizDescriptor<never> | undefined,
): ChartOrderBy[] {
  const stored = params.spec?.orderby ?? [];
  if (!descriptor || stored.length === 0) return stored;
  const config = descriptor.fromParams(params);
  const built = (orderby: ChartOrderBy[]) => descriptor.buildSpec(config, {
    filters: params.spec?.filters ?? [],
    rowLimit: params.spec?.row_limit ?? 1000,
    temporalUnits: params.spec?.temporal_units ?? {},
    orderby,
  }).orderby;
  /**
   * THE SHORTEST AUTHORED PREFIX THAT REBUILDS THE STORED SORT. A stored `orderby` is the author's
   * clauses followed by whatever the descriptor appends, so the first `k` for which building with
   * `stored[0..k]` gives `stored` back is what the author wrote. Dropping every clause that also
   * appears in the derived list was the old reading, and it was wrong once a derived list can hold
   * a clause an author can also write: a row chart derives `[metric DESC, dimension ASC]` (KI-045),
   * so an authored `dimension ASC` would have been taken for derived and replaced by the default.
   */
  for (let k = 0; k <= stored.length; k++) {
    const head = stored.slice(0, k);
    const again = built(head);
    if (again.length === stored.length && again.every((o, i) => same(o, stored[i]))) return head;
  }
  // A stored sort no prefix rebuilds (hand-edited, or a descriptor that has since changed): keep
  // what is not derived, the reading this used before.
  const derived = built([]);
  return stored.filter((o) => !derived.some((d) => same(d, o)));
}
