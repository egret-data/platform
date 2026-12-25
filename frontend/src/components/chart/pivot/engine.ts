export interface PivotInput {
  columns: string[];          // result column names
  rows: unknown[][];          // result rows
  rowDims: string[];          // ordered row dimension names
  colDims: string[];          // ordered column dimension names
  metrics: string[];          // ordered metric names
  showRowTotals: boolean;     // right "Total" column (collapse all col dims)
  showColTotals: boolean;     // nested row-subtotal rows + bottom grand-total row
  condense: boolean;          // drop a subtotal row when its group has one child
  collapsed: Set<string>;     // serialized row-group paths that are collapsed
  sortDims?: Record<string, "asc" | "desc">;  // row-dimension name -> direction; absent = ascending
  /** row-dimension name -> whether it contributes a subtotal band. Absent = the default in
   * `dimShowsTotals` (on for every dimension except the innermost). Narrows `showColTotals`,
   * never widens it. */
  dimTotals?: Record<string, boolean>;
  /** metric name -> its `column_title`, when one is set. Only used to decide whether the metric
   * sub-header is worth a row; the renderer still reads the title from `columnSettings`. */
  metricTitles?: Record<string, string>;
  /** metric name -> how its cells are expressed (spec §4.4, `pivot.showValuesAs`). Absent or
   * `value` = the raw aggregate, exactly as before. */
  showValuesAs?: Record<string, ShowValuesAs>;
}

export type CellValue = number | string | null;

/** How a value field's cells are expressed: the raw aggregate, or its share of the grand total,
 * of its row's total or of its column's total. */
export type ShowValuesAs = "value" | "pct_total" | "pct_row" | "pct_col";
export const SHOW_VALUES_AS: readonly ShowValuesAs[] = ["value", "pct_total", "pct_row", "pct_col"];

/** What a percent cell shows when its denominator is zero or NULL — a share of nothing is not
 * a number, and `NaN%` / `Infinity%` on screen reads as a bug rather than as "undefined". */
export const NO_SHARE = "—";

const asNumber = (v: CellValue): number | null => {
  if (v === null) return null;
  if (typeof v === "string" && v.trim() === "") return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
};

/** `num / den` as a share. A NULL numerator stays blank (there is nothing to express); a zero,
 * NULL or non-numeric denominator shows `NO_SHARE`. */
function share(num: CellValue, den: CellValue): CellValue {
  const n = asNumber(num);
  if (n === null) return null;
  const d = asNumber(den);
  if (d === null || d === 0) return NO_SHARE;
  return n / d;
}

/** key for the value map: JSON of [rowPath, colPath]. */
const pathKey = (rowPath: (string | null)[], colPath: (string | null)[]) =>
  JSON.stringify([rowPath, colPath]);

/**
 * Why this result cannot be laid out as a pivot, in words a reader can act on — the counterpart to
 * `sankeyProblem`, and pure for the same reason: it is decidable from the input alone.
 *
 * A pivot is laid out from the `__grp_i` marker columns the backend emits as `GROUPING(x)`, one per
 * dimension, and it emits them only when the query spec carries `rollup_groups`. A chart persisted
 * with `rollup_groups: []` therefore comes back with its dimensions and its metric but no markers —
 * and `indexResult` could not tell that apart from markers that are all zero. `idx("__grp_0")`
 * returned -1, `r[-1]` was `undefined`, `Number(undefined)` was `NaN`, `NaN === 0` was false, so
 * every row classified into the `([], [])` cell and overwrote the one before it. The result was a
 * header with a single blank leaf and one "Grand totals" row carrying the LAST row's value: a
 * plausible-looking table assembled from one row of many, with nothing on screen to say so.
 *
 * Nothing here is checked when there are no dimensions to place — a metric-only result needs no
 * markers and lays out correctly without them.
 */
export function pivotProblem(input: PivotInput): string | undefined {
  if (input.rowDims.length === 0 && input.colDims.length === 0) return undefined;
  if (input.columns.includes("__grp_0")) return undefined;
  return "These results are missing the grouping columns this pivot is laid out from, so its rows cannot be placed. Open the chart in the editor and save it again to rebuild its query.";
}

export interface Indexed {
  rowLeafPaths: (string | null)[][];   // distinct full row paths, first-appearance order
  colLeafPaths: (string | null)[][];   // distinct full col paths, first-appearance order
  cell: (rowPath: (string | null)[], colPath: (string | null)[], metric: string) => CellValue;
}

/** Classify each flat ROLLUP×ROLLUP row and build a value map keyed by (rowPath, colPath). */
export function indexResult(input: PivotInput): Indexed {
  const idx = (name: string) => input.columns.indexOf(name);
  const m = input.rowDims.length;
  const n = input.colDims.length;
  const rowDimIdx = input.rowDims.map(idx);
  const colDimIdx = input.colDims.map(idx);
  const metricIdx = new Map(input.metrics.map((mn) => [mn, idx(mn)]));
  // marker for dimensions[k] is __grp_k, dimensions = rowDims ++ colDims
  const rowGrpIdx = input.rowDims.map((_, k) => idx(`__grp_${k}`));
  const colGrpIdx = input.colDims.map((_, k) => idx(`__grp_${m + k}`));

  const values = new Map<string, Record<string, CellValue>>();
  const rowLeafPaths: (string | null)[][] = [];
  const colLeafPaths: (string | null)[][] = [];
  const seenRow = new Set<string>();
  const seenCol = new Set<string>();

  for (const r of input.rows) {
    // active prefix length = count of leading dims with GROUPING marker 0
    let i = 0;
    while (i < m && Number(r[rowGrpIdx[i]]) === 0) i++;
    let j = 0;
    while (j < n && Number(r[colGrpIdx[j]]) === 0) j++;
    const rowPath = rowDimIdx.slice(0, i).map((c) => r[c] as string | null);
    const colPath = colDimIdx.slice(0, j).map((c) => r[c] as string | null);
    const rec: Record<string, CellValue> = {};
    for (const [mn, mi] of metricIdx) rec[mn] = r[mi] as CellValue;
    values.set(pathKey(rowPath, colPath), rec);
    if (i === m && j === n) {
      const rk = JSON.stringify(rowPath);
      if (!seenRow.has(rk)) {
        seenRow.add(rk);
        rowLeafPaths.push(rowPath);
      }
      const ck = JSON.stringify(colPath);
      if (!seenCol.has(ck)) {
        seenCol.add(ck);
        colLeafPaths.push(colPath);
      }
    }
  }

  const cell = (rowPath: (string | null)[], colPath: (string | null)[], metric: string): CellValue => {
    const rec = values.get(pathKey(rowPath, colPath));
    return rec ? rec[metric] ?? null : null;
  };

  return { rowLeafPaths, colLeafPaths, cell };
}

export interface ColLeaf {
  colPath: (string | null)[];
  metric: string;
  isTotal: boolean;        // the right-hand "Total" column group (colPath = [])
  /** Set when this leaf's metric is shown as a percent; the renderer formats it as one. */
  showAs?: Exclude<ShowValuesAs, "value">;
}
export interface TopCell {
  label: string;
  colSpan: number;
  rowSpan?: number;
  metric?: string;    // set when this cell is a metric sub-header, for column_title lookup
  /** Column dimension this cell heads, with its raw value — so the renderer can format the label
   * (a month bucket should read "January 2026", not the raw `2026-01-01`). Absent on the metric
   * sub-header and on the synthetic "Total" group. */
  dim?: string;
  raw?: string | null;
}
export interface RowHeaderCell {
  label: string;
  /** Raw dimension value behind `label`, for formatting. Absent on subtotal/grand-total rows,
   * whose labels are prose rather than a value. */
  raw?: string | null;
  depth: number;           // which row-dim column it starts at
  rowSpan: number;
  colSpan: number;
  path?: (string | null)[]; // the group path this cell heads (for the collapse toggle)
  collapsible?: boolean;    // group has a subtotal → can be collapsed
  collapsed?: boolean;      // currently collapsed (renderer shows [+] vs [–])
}
export interface BodyRow {
  rowPath: (string | null)[];
  kind: "leaf" | "subtotal" | "grand";
  headerCells: RowHeaderCell[]; // only cells that START on this row
  values: CellValue[];          // what the cells show, aligned to colLeaves (a share under showAs)
  /** The cells' own values before any `showAs` share, aligned to colLeaves. Present only when some leaf shows a
   *  percent; conditional formatting tests these, since a rule is written against the column's numbers. */
  raw?: CellValue[];
}
export interface Pivot {
  rowDimNames: string[];
  topHeader: TopCell[][];       // one array per top-header level
  colLeaves: ColLeaf[];
  bodyRows: BodyRow[];
}

interface TreeNode {
  value: string | null;
  children: TreeNode[];
  childByValue: Map<string | null, TreeNode>;
}
const newNode = (value: string | null): TreeNode => ({ value, children: [], childByValue: new Map() });

function buildTree(paths: (string | null)[][]): TreeNode {
  const root = newNode(null);
  for (const path of paths) {
    let cur = root;
    for (const v of path) {
      let next = cur.childByValue.get(v);
      if (!next) {
        next = newNode(v);
        cur.childByValue.set(v, next);
        cur.children.push(next);
      }
      cur = next;
    }
  }
  return root;
}

/**
 * The collator for pivot labels: the Unicode root collation (CLDR root, tertiary strength).
 *
 * `"en"` rather than `"und"`: an engine has no "und" locale, so `new Intl.Collator("und")` falls
 * back to the runtime's default — a browser in Vietnamese then sorts `Đ` after `Dz`, one in Swedish
 * puts `Ö` after `Z`. English has no tailoring over the root order, so `"en"` *is* the root order
 * in every ICU-based engine. The Rust layout (G4 T2) collates with ICU root and must agree.
 */
const ROOT_COLLATOR = new Intl.Collator("en", { usage: "sort", sensitivity: "variant", numeric: false });

/** Compare by Unicode code point (not UTF-16 unit), the order Rust's `str::cmp` gives. */
function cmpCodePoints(a: string, b: string): number {
  const ia = a[Symbol.iterator]();
  const ib = b[Symbol.iterator]();
  for (;;) {
    const x = ia.next();
    const y = ib.next();
    if (x.done || y.done) return x.done === y.done ? 0 : x.done ? -1 : 1;
    const d = (x.value.codePointAt(0) ?? 0) - (y.value.codePointAt(0) ?? 0);
    if (d !== 0) return d;
  }
}

/** Decimal text: an optional sign, digits with an optional point (or a point and digits), an
 * optional exponent. Number() also reads `0x10`, `0b11`, `0o7` and `Infinity`, which a reader sees
 * as codes, not numbers; the Rust layout (G4 T2) applies the same pattern. */
const DECIMAL_TEXT = /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/;

const numericOf = (v: unknown): number | null => {
  if (typeof v === "number") return Number.isFinite(v) ? v : null;
  if (typeof v === "string") {
    const t = v.trim();
    if (!DECIMAL_TEXT.test(t)) return null;
    const n = Number(t);
    return Number.isFinite(n) ? n : null;
  }
  return null;
};

/**
 * The one order for pivot labels, shared with the Rust layout through the golden fixtures in
 * `crates/egret-sheets/tests/fixtures/pivot`. A total order, independent of the browser's language:
 *
 * 1. null (and undefined) first, so it leads ascending and trails descending;
 * 2. then numbers and numeric-looking text, by value — all of them before any other text, which
 *    keeps the order transitive when a dimension mixes numbers and digit-leading text;
 * 3. then text by the Unicode root collation;
 * 4. any tie left (`1` against `"1.0"`, a composed `é` against a decomposed one) by the code points
 *    of the label's text.
 */
export function comparePivotValues(a: unknown, b: unknown): number {
  if (a === b) return 0;
  const an = a === null || a === undefined;
  const bn = b === null || b === undefined;
  if (an || bn) return an === bn ? 0 : an ? -1 : 1;
  const sa = String(a);
  const sb = String(b);
  const na = numericOf(a);
  const nb = numericOf(b);
  if (na !== null && nb !== null) {
    if (na !== nb) return na < nb ? -1 : 1;
    return cmpCodePoints(sa, sb);
  }
  if ((na === null) !== (nb === null)) return na !== null ? -1 : 1;
  return ROOT_COLLATOR.compare(sa, sb) || cmpCodePoints(sa, sb);
}

/**
 * Order a dimension tree's children.
 *
 * `sortDims` overrides a level's direction; without one a level sorts **ascending**, it does not
 * keep the order the rows happened to arrive in. That default is the fix for a real defect: the
 * pivot's query sets `orderby: []`, so first-appearance order is whatever the engine returned, and
 * a month-bucketed column dimension came back `2026-02, 2026-03, 2026-01`. Non-deterministic
 * output that changes between runs is worse than any particular order, and Metabase sorts both
 * axes too (its sample pivot runs Q2 2025 → Q4 2026 across, Affiliate → Twitter down).
 */
function sortTree(
  node: TreeNode,
  depth: number,
  dims: string[],
  sortDims: Record<string, "asc" | "desc">,
) {
  const sign = sortDims[dims[depth]] === "desc" ? -1 : 1;
  node.children.sort((a, b) => comparePivotValues(a.value, b.value) * sign);
  for (const ch of node.children) sortTree(ch, depth + 1, dims, sortDims);
}

/**
 * Whether the row dimension at `depth` contributes a subtotal band.
 *
 * Metabase carries this per column (`pivot_table.column_show_totals`) rather than as one switch,
 * and defaults it **on for every row dimension except the last** — a subtotal under the innermost
 * dimension has exactly one child, so it would restate the leaf row directly above it.
 *
 * Resolved here rather than stored, so a pivot saved before this existed picks up the default —
 * the program's rule since chart 01. `input.showColTotals` stays the all-or-nothing shortcut, and
 * is checked by the caller before this is consulted.
 *
 * The default is deliberately a no-op: only a node with children reaches the subtotal branch, and
 * a row path is as long as `rowDims`, so the innermost dimension's nodes are always leaves. This
 * setting can therefore only ever turn a band OFF — every existing pivot renders exactly as before.
 */
function dimShowsTotals(input: PivotInput, depth: number): boolean {
  const name = input.rowDims[depth];
  const stored = name != null ? input.dimTotals?.[name] : undefined;
  if (stored !== undefined) return stored;
  return depth < input.rowDims.length - 1;
}

export function buildPivot(input: PivotInput): Pivot {
  const ix = indexResult(input);
  const m = input.rowDims.length;
  const rowTree = buildTree(ix.rowLeafPaths);
  sortTree(rowTree, 0, input.rowDims, input.sortDims ?? {});
  const colTree = buildTree(ix.colLeafPaths);
  // Columns have no sort UI — there is no header to click — so they always sort ascending. Before
  // this they were left in arrival order, which is how a month-bucketed axis rendered out of
  // sequence.
  sortTree(colTree, 0, input.colDims, {});

  // ----- column leaves (full col paths × metrics, + optional Total group) -----
  const colLeafPaths: (string | null)[][] = [];
  (function collect(node: TreeNode, path: (string | null)[]) {
    if (node.children.length === 0) {
      if (path.length > 0) colLeafPaths.push(path);
      return;
    }
    for (const ch of node.children) collect(ch, [...path, ch.value]);
  })(colTree, []);
  const effectiveColPaths = colLeafPaths.length ? colLeafPaths : [[]];

  const modeOf = (metric: string): ColLeaf["showAs"] => {
    const mode = input.showValuesAs?.[metric];
    return mode && mode !== "value" && SHOW_VALUES_AS.includes(mode) ? mode : undefined;
  };
  const leaf = (colPath: (string | null)[], metric: string, isTotal: boolean): ColLeaf => {
    const showAs = modeOf(metric);
    return showAs ? { colPath, metric, isTotal, showAs } : { colPath, metric, isTotal };
  };
  const colLeaves: ColLeaf[] = [];
  for (const cp of effectiveColPaths) {
    for (const metric of input.metrics) colLeaves.push(leaf(cp, metric, false));
  }
  if (input.showRowTotals && input.colDims.length > 0) {
    for (const metric of input.metrics) colLeaves.push(leaf([], metric, true));
  }

  // ----- top header levels (merge consecutive same-prefix column cells) -----
  const C = input.colDims.length;
  const nMetric = input.metrics.length;
  const topHeader: TopCell[][] = [];
  for (let d = 0; d < C; d++) {
    const level: TopCell[] = [];
    let g = 0;
    while (g < effectiveColPaths.length) {
      const pref = JSON.stringify(effectiveColPaths[g].slice(0, d + 1));
      let count = 0;
      while (
        g + count < effectiveColPaths.length &&
        JSON.stringify(effectiveColPaths[g + count].slice(0, d + 1)) === pref
      ) {
        count++;
      }
      level.push({
        label: String(effectiveColPaths[g][d] ?? ""),
        colSpan: count * nMetric,
        dim: input.colDims[d],
        raw: effectiveColPaths[g][d],
      });
      g += count;
    }
    // the right-hand "Total" group spans all column-dim header levels — emit once on level 0.
    if (input.showRowTotals && d === 0) {
      level.push({ label: "Total", colSpan: nMetric, rowSpan: C });
    }
    topHeader.push(level);
  }
  // Metric sub-header — one cell per colLeaf, aligned to the values.
  //
  // Normally only worth a row when there is more than one metric to tell apart (or no column
  // dimension, where it is the only header there is). The third case is renaming: with a single
  // metric under column dimensions there was nowhere for its `column_title` to appear, so typing
  // one in the Formatting panel changed nothing at all — a setting that silently did nothing.
  const renamedMetric = input.metricTitles
    ? input.metrics.some((m) => (input.metricTitles?.[m] ?? "") !== "")
    : false;
  if (nMetric > 1 || C === 0 || renamedMetric) {
    topHeader.push(colLeaves.map((cl) => ({ label: cl.metric, colSpan: 1, metric: cl.metric })));
  }

  // ----- body rows (depth-first over row tree, inserting subtotals; collapse-aware) -----
  const bodyRows: BodyRow[] = [];

  // A percent is read from the ROLLUP rows the result already carries, never summed here: the
  // row total of any body row (leaf or subtotal) is its own rowPath with every column dim rolled
  // up, the column total is every row dim rolled up, and the grand total is both. Summing the
  // visible cells instead would be wrong for avg/min/max/count_distinct and under collapse.
  function rowValues(rowPath: (string | null)[]): CellValue[] {
    return colLeaves.map((cl) => {
      const v = ix.cell(rowPath, cl.colPath, cl.metric);
      switch (cl.showAs) {
        case "pct_total": return share(v, ix.cell([], [], cl.metric));
        case "pct_row": return share(v, ix.cell(rowPath, [], cl.metric));
        case "pct_col": return share(v, ix.cell([], cl.colPath, cl.metric));
        default: return v;
      }
    });
  }

  // emit body rows for `node`'s children, each occupying row-dim column `depth`. returns rows emitted.
  function emitChildren(node: TreeNode, path: (string | null)[], depth: number): number {
    let span = 0;
    for (const ch of node.children) {
      const childPath = [...path, ch.value];
      const isGroup = ch.children.length > 0;
      const hasSubtotal =
        input.showColTotals &&
        dimShowsTotals(input, depth) &&
        isGroup &&
        (!input.condense || ch.children.length > 1);

      if (!isGroup) {
        const start = bodyRows.length;
        bodyRows.push({ rowPath: childPath, kind: "leaf", headerCells: [], values: rowValues(childPath) });
        bodyRows[start].headerCells.push({ label: String(ch.value ?? ""), raw: ch.value, depth, rowSpan: 1, colSpan: 1 });
        span += 1;
        continue;
      }

      if (hasSubtotal && input.collapsed.has(JSON.stringify(childPath))) {
        // collapsed group → a single subtotal row carrying the group's aggregate + a collapsed toggle
        bodyRows.push({
          rowPath: childPath,
          kind: "subtotal",
          headerCells: [{ label: String(ch.value ?? ""), raw: ch.value, depth, rowSpan: 1, colSpan: m - depth, path: childPath, collapsible: true, collapsed: true }],
          values: rowValues(childPath),
        });
        span += 1;
        continue;
      }

      const start = bodyRows.length;
      const childSpan = emitChildren(ch, childPath, depth + 1);
      bodyRows[start].headerCells.push({
        label: String(ch.value ?? ""),
        raw: ch.value,
        depth,
        rowSpan: childSpan,
        colSpan: 1,
        ...(hasSubtotal ? { path: childPath, collapsible: true, collapsed: false } : {}),
      });
      span += childSpan;

      if (hasSubtotal) {
        bodyRows.push({
          rowPath: childPath,
          kind: "subtotal",
          headerCells: [{ label: `Totals for ${String(ch.value ?? "")}`, depth, rowSpan: 1, colSpan: m - depth }],
          values: rowValues(childPath),
        });
        span += 1;
      }
    }
    return span;
  }

  emitChildren(rowTree, [], 0);

  if (input.showColTotals) {
    bodyRows.push({
      rowPath: [],
      kind: "grand",
      headerCells: [{ label: "Grand totals", depth: 0, rowSpan: 1, colSpan: m }],
      values: rowValues([]),
    });
  }

  const anyShare = colLeaves.some((cl) => cl.showAs !== undefined);
  for (const br of bodyRows) {
    br.headerCells.sort((a, b) => a.depth - b.depth);
    if (anyShare) br.raw = colLeaves.map((cl) => ix.cell(br.rowPath, cl.colPath, cl.metric));
  }

  return { rowDimNames: input.rowDims, topHeader, colLeaves, bodyRows };
}
