import type { PivotInput, ShowValuesAs } from "../engine";

/**
 * The cases behind the shared pivot fixtures (`crates/egret-sheets/tests/fixtures/pivot`).
 *
 * Each case is a small table of records plus the pivot's settings. `rollup` turns it into the flat
 * result the backend returns for a pivot — one row per grouping set of ROLLUP(row dims) ×
 * ROLLUP(column dims), with a `__grp_k` marker per dimension (1 = rolled up) — so the fixtures hold
 * exactly what `buildPivot` and the Rust layout (G4 T2) read, and nobody writes subtotals by hand.
 *
 * Regenerate after changing a case or the engine: `UPDATE_PIVOT_GOLDEN=1 npx vitest run golden`.
 */

type Agg = "sum" | "count" | "max" | "decimal";
type Rec = Record<string, unknown>;

export interface GoldenCase {
  name: string;
  rowDims: string[];
  colDims: string[];
  metrics: { name: string; agg: Agg; field?: string }[];
  records: Rec[];
  options?: Partial<Omit<PivotInput, "columns" | "rows" | "rowDims" | "colDims" | "metrics" | "collapsed">> & {
    collapsed?: (string | null)[][];
  };
}

/** Exact decimal sum of decimal strings, so values past 15 significant digits survive. */
function decimalSum(values: unknown[]): string | null {
  const parts = values.filter((v) => v !== null && v !== undefined).map(String);
  if (parts.length === 0) return null;
  const scale = Math.max(0, ...parts.map((p) => (p.split(".")[1] ?? "").length));
  const total = parts.reduce((acc, p) => {
    const [i, f = ""] = p.split(".");
    return acc + BigInt(i + f.padEnd(scale, "0"));
  }, 0n);
  const neg = total < 0n;
  const digits = (neg ? -total : total).toString().padStart(scale + 1, "0");
  const int = digits.slice(0, digits.length - scale);
  const frac = digits.slice(digits.length - scale);
  return `${neg ? "-" : ""}${int}${scale ? `.${frac}` : ""}`;
}

function aggregate(agg: Agg, values: unknown[]): unknown {
  const present = values.filter((v) => v !== null && v !== undefined);
  switch (agg) {
    case "count": return present.length;
    case "decimal": return decimalSum(present);
    case "max": return present.length ? Math.max(...present.map(Number)) : null;
    case "sum": return present.length ? present.reduce<number>((a, v) => a + Number(v), 0) : null;
  }
}

export function rollup(c: GoldenCase): { columns: string[]; rows: unknown[][] } {
  const dims = [...c.rowDims, ...c.colDims];
  const columns = [...dims, ...c.metrics.map((m) => m.name), ...dims.map((_, k) => `__grp_${k}`)];
  const rows: unknown[][] = [];
  for (let i = c.rowDims.length; i >= 0; i--) {
    for (let j = c.colDims.length; j >= 0; j--) {
      const active = [...c.rowDims.slice(0, i), ...c.colDims.slice(0, j)];
      const groups = new Map<string, Rec[]>();
      for (const r of c.records) {
        const key = JSON.stringify(active.map((d) => r[d] ?? null));
        const g = groups.get(key);
        if (g) g.push(r);
        else groups.set(key, [r]);
      }
      // A grand total over no rows is still one row, as SQL's empty grouping set gives.
      if (groups.size === 0 && active.length === 0) groups.set("[]", []);
      for (const [key, recs] of groups) {
        const vals = JSON.parse(key) as unknown[];
        const byDim = new Map(active.map((d, k) => [d, vals[k]]));
        rows.push([
          ...dims.map((d) => (byDim.has(d) ? byDim.get(d) : null)),
          ...c.metrics.map((m) => aggregate(m.agg, recs.map((r) => r[m.field ?? m.name]))),
          ...dims.map((d) => (byDim.has(d) ? 0 : 1)),
        ]);
      }
    }
  }
  return { columns, rows };
}

/** The fixture's `input`: a `PivotInput` with `collapsed` as an array of row paths. */
export type FixtureInput = Omit<PivotInput, "collapsed"> & { collapsed: string[] };

export function fixtureInput(c: GoldenCase): FixtureInput {
  const { collapsed = [], ...options } = c.options ?? {};
  return {
    ...rollup(c),
    rowDims: c.rowDims,
    colDims: c.colDims,
    metrics: c.metrics.map((m) => m.name),
    showRowTotals: true,
    showColTotals: true,
    condense: false,
    ...options,
    collapsed: collapsed.map((p) => JSON.stringify(p)),
  };
}

// ----- data -----

const SALES: Rec[] = [
  { region: "North", country: "Norway", city: "Oslo", store: "S1", seg: "SMB", channel: "Web", tier: "A", revenue: 120, units: 3, price: 40 },
  { region: "North", country: "Norway", city: "Bergen", store: "S2", seg: "ENT", channel: "Store", tier: "B", revenue: 300, units: 5, price: 60 },
  { region: "North", country: "Sweden", city: "Malmö", store: "S3", seg: "SMB", channel: "Store", tier: "A", revenue: 80, units: 2, price: 40 },
  { region: "North", country: "Sweden", city: "Örebro", store: "S4", seg: "SMB", channel: "Web", tier: "B", revenue: 50, units: 1, price: 50 },
  { region: "South", country: "Spain", city: "Ávila", store: "S5", seg: "ENT", channel: "Web", tier: "A", revenue: 410, units: 7, price: 58 },
  { region: "South", country: "Spain", city: "Sevilla", store: "S6", seg: "SMB", channel: "Store", tier: "A", revenue: 90, units: 3, price: 30 },
  { region: "South", country: "Italy", city: "Roma", store: "S7", seg: "ENT", channel: "Store", tier: "B", revenue: 220, units: 4, price: 55 },
  { region: "East", country: "Viet Nam", city: "Đà Nẵng", store: "S8", seg: "SMB", channel: "Web", tier: "A", revenue: 60, units: 2, price: 30 },
  { region: "East", country: "Viet Nam", city: "Hà Nội", store: "S9", seg: "ENT", channel: "Web", tier: "B", revenue: 150, units: 3, price: 50 },
  { region: "East", country: "Viet Nam", city: "Da Nang", store: "S10", seg: "SMB", channel: "Store", tier: "A", revenue: 40, units: 1, price: 40 },
];

const REV = { name: "revenue", agg: "sum" as const };
const THREE = [REV, { name: "units", agg: "sum" as const }, { name: "max_price", agg: "max" as const, field: "price" }];
const pct = (mode: ShowValuesAs) => ({ showValuesAs: { revenue: mode } });

const MONTHS: Rec[] = [
  { month: "2026-03-01", seg: "SMB", revenue: 30 },
  { month: "2026-01-01", seg: "ENT", revenue: 10 },
  { month: "2026-02-01", seg: "SMB", revenue: 20 },
  { month: "2025-12-01", seg: "ENT", revenue: 5 },
  { month: "2026-01-01", seg: "SMB", revenue: 15 },
];

export const GOLDEN_CASES: GoldenCase[] = [
  { name: "r0_c0_m1", rowDims: [], colDims: [], metrics: [REV], records: SALES },
  { name: "r0_c0_m3", rowDims: [], colDims: [], metrics: THREE, records: SALES },
  { name: "r0_c3_m1", rowDims: [], colDims: ["seg", "channel", "tier"], metrics: [REV], records: SALES },
  { name: "r4_c1_m1", rowDims: ["region", "country", "city", "store"], colDims: ["seg"], metrics: [REV], records: SALES },
  { name: "r1_c0_m1", rowDims: ["region"], colDims: [], metrics: [REV], records: SALES },
  { name: "r0_c1_m1", rowDims: [], colDims: ["seg"], metrics: [REV], records: SALES },
  { name: "r1_c1_m1", rowDims: ["region"], colDims: ["seg"], metrics: [REV], records: SALES },
  { name: "r1_c1_m3", rowDims: ["region"], colDims: ["seg"], metrics: THREE, records: SALES },
  { name: "r2_c1_m1", rowDims: ["region", "country"], colDims: ["seg"], metrics: [REV], records: SALES },
  { name: "r2_c0_m3", rowDims: ["region", "country"], colDims: [], metrics: THREE, records: SALES },
  { name: "r1_c3_m1", rowDims: ["region"], colDims: ["seg", "channel", "tier"], metrics: [REV], records: SALES },
  { name: "r2_c3_m3", rowDims: ["region", "country"], colDims: ["seg", "channel", "tier"], metrics: THREE, records: SALES },
  { name: "r4_c0_m1", rowDims: ["region", "country", "city", "store"], colDims: [], metrics: [REV], records: SALES },
  { name: "r4_c3_m1", rowDims: ["region", "country", "city", "store"], colDims: ["seg", "channel", "tier"], metrics: [REV], records: SALES },
  { name: "totals_off", rowDims: ["region", "country"], colDims: ["seg"], metrics: [REV], records: SALES,
    options: { showRowTotals: false, showColTotals: false } },
  { name: "row_totals_only", rowDims: ["region", "country"], colDims: ["seg"], metrics: [REV], records: SALES,
    options: { showRowTotals: true, showColTotals: false } },
  { name: "col_totals_only", rowDims: ["region", "country"], colDims: ["seg"], metrics: [REV], records: SALES,
    options: { showRowTotals: false, showColTotals: true } },
  { name: "dim_totals_off_level0", rowDims: ["region", "country", "city"], colDims: [], metrics: [REV], records: SALES,
    options: { dimTotals: { region: false } } },
  { name: "dim_totals_on_innermost", rowDims: ["region", "country"], colDims: [], metrics: [REV], records: SALES,
    options: { dimTotals: { country: true } } },
  { name: "condensed", rowDims: ["region", "country"], colDims: ["seg"], metrics: [REV], records: SALES,
    options: { condense: true } },
  { name: "collapsed_one", rowDims: ["region", "country"], colDims: ["seg"], metrics: [REV], records: SALES,
    options: { collapsed: [["North"]] } },
  { name: "collapsed_two", rowDims: ["region", "country", "city"], colDims: [], metrics: [REV], records: SALES,
    options: { collapsed: [["South"], ["North", "Sweden"]] } },
  { name: "sort_desc", rowDims: ["region", "country"], colDims: ["seg"], metrics: [REV], records: SALES,
    options: { sortDims: { region: "desc", country: "asc" } } },
  { name: "pct_total", rowDims: ["region"], colDims: ["seg"], metrics: [REV], records: SALES, options: pct("pct_total") },
  { name: "pct_row", rowDims: ["region"], colDims: ["seg"], metrics: [REV], records: SALES, options: pct("pct_row") },
  { name: "pct_col", rowDims: ["region"], colDims: ["seg"], metrics: [REV], records: SALES, options: pct("pct_col") },
  { name: "null_and_blank_labels", rowDims: ["region"], colDims: ["seg"], metrics: [REV], records: [
    { region: null, seg: "SMB", revenue: 1 },
    { region: "(blank)", seg: "SMB", revenue: 2 },
    { region: "", seg: null, revenue: 3 },
    { region: "East", seg: "(blank)", revenue: 4 },
    { region: "East", seg: "", revenue: 5 },
  ] },
  { name: "zero_denominator", rowDims: ["region"], colDims: ["seg"], metrics: [REV], records: [
    { region: "North", seg: "SMB", revenue: 5 },
    { region: "North", seg: "ENT", revenue: -5 },
    { region: "South", seg: "SMB", revenue: 0 },
    { region: "South", seg: "ENT", revenue: null },
  ], options: { showValuesAs: { revenue: "pct_row" } } },
  { name: "renamed_metric", rowDims: ["region"], colDims: ["seg"], metrics: [REV], records: SALES,
    options: { metricTitles: { revenue: "Sales" } } },
  { name: "empty_result", rowDims: ["region"], colDims: ["seg"], metrics: [REV], records: [] },
  { name: "missing_combinations", rowDims: ["region", "country"], colDims: ["seg", "channel"], metrics: [REV], records: [
    { region: "North", country: "Norway", seg: "SMB", channel: "Web", revenue: 1 },
    { region: "South", country: "Spain", seg: "ENT", channel: "Store", revenue: 2 },
    { region: "East", country: "Viet Nam", seg: "SMB", channel: "Store", revenue: 3 },
  ] },
  { name: "decimals_beyond_15_digits", rowDims: ["region"], colDims: [], metrics: [{ name: "amount", agg: "decimal" }], records: [
    { region: "North", amount: "12345678901234567.891" },
    { region: "North", amount: "0.000000000000000001" },
    { region: "South", amount: "-98765432109876543.21" },
    { region: "South", amount: "1.10" },
  ] },
  { name: "dates_by_month", rowDims: ["month"], colDims: ["seg"], metrics: [REV], records: MONTHS },
  { name: "dates_by_quarter", rowDims: ["seg"], colDims: ["quarter"], metrics: [REV], records: [
    { quarter: "2026-04-01", seg: "SMB", revenue: 7 },
    { quarter: "2025-10-01", seg: "SMB", revenue: 3 },
    { quarter: "2026-01-01", seg: "ENT", revenue: 9 },
    { quarter: "2026-07-01", seg: "ENT", revenue: 1 },
  ] },
  { name: "accented_and_vietnamese_labels", rowDims: ["city"], colDims: [], metrics: [REV], records: [
    "Zurich", "Đà Nẵng", "Da Nang", "Dz", "Ăn Quán", "An Giang", "Ânh", "Örebro", "Oslo", "Ávila", "apple", "Apple",
    "\u00e9clair", "e\u0301clair", "Ha", "Hà Nội",
  ].map((city, k) => ({ city, revenue: k + 1 })) },
  { name: "numeric_looking_text", rowDims: ["code"], colDims: [], metrics: [REV], records: [
    "10", "9", "1e2", "007", " 8", "-3", "x10", "10a", "Infinity", "NaN", "", "1.50",
  ].map((code, k): { code: unknown; revenue: number } => ({ code, revenue: k + 1 })).concat([{ code: 2, revenue: 100 }, { code: null, revenue: 200 }]) },
  // JS Number() reads all of these; only decimal text counts as a number (hex, binary and octal are codes).
  { name: "numeric_edge_text", rowDims: ["code"], colDims: [], metrics: [REV], records: [
    "0x10", "0X1F", "0b11", "0o7", "+5", ".5", "5.", "\u00a05\u00a0", "\ufeff7", "\t6\n", "1e3", "-0", "0", "+.5e1",
    "1_000", "1,5", "--1", "٣",
  ].map((code, k) => ({ code, revenue: k + 1 })) },
  { name: "accents_and_case", rowDims: ["word"], colDims: ["kind"], metrics: [REV], records: [
    "résumé", "Résumé", "RESUME", "resume", "élan", "Élan", "ÉLAN", "elan", "Ångström", "angstrom", "Ñandú", "nandu",
    "straße", "STRASSE", "İstanbul", "istanbul", "æble", "Æble", "œuvre", "Zoë", "zoe", "Ǆ", "ǅ", "ǆ",
  ].map((word, k) => ({ word, kind: k % 2 ? "Upper" : "lower", revenue: k + 1 })) },
];
