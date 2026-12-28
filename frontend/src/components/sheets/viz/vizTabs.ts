import type { VizType } from "@/api/charts";
import type { DatasetColumn, DatasetMetric } from "@/api/datasets";
import type { CellRange, ColumnType, SheetColumnMeta, SheetTab, SheetViz, VizColumn, VizSource, WorkbookDoc } from "@/api/generated/model";
import { getDescriptor } from "@/components/chart/viz/registry";
import { addTab, newTabKey } from "@/components/sheets/doc/docOps";
import { vizFields } from "./fields";

/** Chart types a chart tab may use (spec §6.1), in gallery order; mirrors `egret_sheets::viz::CHART_TYPES`. */
export const SHEET_CHART_TYPES: readonly VizType[] = [
  "bar", "row", "line", "area", "scatter", "combo", "pie", "scalar", "smartscalar", "progress", "gauge", "funnel",
  "waterfall", "boxplot", "sankey",
];

/** The viz type a new chart tab starts with. */
export const DEFAULT_CHART_TYPE: VizType = "bar";

/** The most result rows a viz asks for (spec §2 `sheets.viz_max_rows` default); the server clamps to the setting. */
export const VIZ_ROW_LIMIT = 10_000;

/** The most cells a range chart reads (spec §2). */
export const MAX_RANGE_CELLS = 10_000;

export function isSheetChartType(viz: string): viz is VizType {
  return (SHEET_CHART_TYPES as readonly string[]).includes(viz);
}

const sameName = (a: string, b: string) => a.normalize("NFC").toLowerCase() === b.normalize("NFC").toLowerCase();

/** `"<base> N"` with the smallest N ≥ 1 no tab uses (case-insensitive): "Pivot 1", "Chart 2". */
export function nextNumberedName(base: string, tabs: readonly { name: string }[]): string {
  for (let n = 1; ; n++) {
    const name = `${base} ${n}`;
    if (!tabs.some(t => sameName(t.name, name))) return name;
  }
}

/**
 * Explore `ChartParamsV2` for an empty viz of this type: the descriptor's default config, its spec with no filters
 * (`spec.filters` is always `[]`, spec §3 S3-5) and its settings.
 */
export function emptyVizParams(viz: VizType): SheetViz["params"] {
  const descriptor = getDescriptor(viz);
  if (descriptor === undefined) throw new Error(`no descriptor for ${viz}`);
  const config = descriptor.defaultConfig;
  const spec = descriptor.buildSpec(config, { filters: [], rowLimit: VIZ_ROW_LIMIT, temporalUnits: {}, orderby: [] });
  return { version: 2, spec: { ...spec, filters: [] }, settings: descriptor.toSettings(config) };
}

/** A viz that names no field: there is nothing to run. */
export function hasNoFields(params: SheetViz["params"]): boolean {
  const spec = (params as { spec?: Record<string, unknown> } | undefined)?.spec ?? {};
  return Object.entries(spec).every(([key, value]) => key === "row_limit" || value === null || value === undefined || (typeof value === "object" && Object.keys(value).length === 0));
}

/** Which tab a source reads and how. */
export function vizSourceOf(source: VizSource): { kind: "tab" | "pivot" | "range"; key: string } {
  if ("tab" in source) return { kind: "tab", key: source.tab };
  if ("pivot" in source) return { kind: "pivot", key: source.pivot };
  return { kind: "range", key: source.range.tab };
}

function kindOf(doc: WorkbookDoc, key: string): string | undefined {
  const tab = (doc.tabs ?? []).find(t => t.key === key);
  return tab === undefined ? undefined : (tab.kind ?? "data");
}

/** Whether `source` names a tab of the kind it needs: a data tab, a pivot tab, or a sheet tab for a range. */
export function sourceFits(doc: WorkbookDoc, source: VizSource): boolean {
  const { kind, key } = vizSourceOf(source);
  const actual = kindOf(doc, key);
  if (kind === "tab") return actual === "data";
  if (kind === "pivot") return actual === "pivot";
  return actual === "sheet" && rangeCells(source as { range: { range: CellRange } }) <= MAX_RANGE_CELLS;
}

function rangeCells(source: { range: { range: CellRange } }): number {
  const r = source.range.range;
  return (Math.abs(r.r1 - r.r0) + 1) * (Math.abs(r.c1 - r.c0) + 1);
}

/** Insert → Pivot table: "Pivot N" on the data tab `sourceKey`, made active. The same doc when it is not a data tab. */
export function insertPivotTab(doc: WorkbookDoc, sourceKey: string): WorkbookDoc {
  if (kindOf(doc, sourceKey) !== "data") return doc;
  const tab: SheetTab = {
    key: newTabKey(doc),
    name: nextNumberedName("Pivot", doc.tabs ?? []),
    kind: "pivot",
    viz: { source: { tab: sourceKey }, viz_type: "pivot_table", params: emptyVizParams("pivot_table"), filters: [] },
  };
  return addTab(doc, tab);
}

/** Insert → Chart: "Chart N" reading `source`, made active. The same doc when the source names the wrong kind of tab. */
export function insertChartTab(doc: WorkbookDoc, source: VizSource): WorkbookDoc {
  if (!sourceFits(doc, source)) return doc;
  const tab: SheetTab = {
    key: newTabKey(doc),
    name: nextNumberedName("Chart", doc.tabs ?? []),
    kind: "chart",
    viz: { source, viz_type: DEFAULT_CHART_TYPE, params: emptyVizParams(DEFAULT_CHART_TYPE), filters: [] },
  };
  return addTab(doc, tab);
}

// ---- A1 ranges ----

function colIndex(letters: string): number {
  let n = 0;
  for (const ch of letters) n = n * 26 + (ch.charCodeAt(0) - 64);
  return n - 1;
}

function colLetters(index: number): string {
  let out = "";
  for (let n = index + 1; n > 0; n = Math.floor((n - 1) / 26)) out = String.fromCharCode(65 + ((n - 1) % 26)) + out;
  return out;
}

/** `"A1:D13"` (either corner first, any case) as a zero-based range; `null` for anything else. */
export function parseA1Range(text: string): CellRange | null {
  const m = /^([A-Za-z]{1,3})([1-9][0-9]{0,6}):([A-Za-z]{1,3})([1-9][0-9]{0,6})$/.exec(text.trim());
  if (m === null) return null;
  const [ca, ra, cb, rb] = [colIndex(m[1]!.toUpperCase()), Number(m[2]) - 1, colIndex(m[3]!.toUpperCase()), Number(m[4]) - 1];
  return { r0: Math.min(ra, rb), c0: Math.min(ca, cb), r1: Math.max(ra, rb), c1: Math.max(ca, cb) };
}

export function formatA1Range(range: CellRange): string {
  return `${colLetters(range.c0)}${range.r0 + 1}:${colLetters(range.c1)}${range.r1 + 1}`;
}

// ---- Fields the chart editor offers ----

const NUMERIC = /^(double|real|float|decimal|numeric|integer|int|bigint|smallint|tinyint|number)/i;

/** A range's headers as columns, typed from a run's result columns: numbers are `n`, everything else text (spec §6.4). */
export function rangeColumns(columns: readonly VizColumn[]): SheetColumnMeta[] {
  return columns.map(c => ({
    id: c.name, title: c.name, type: (NUMERIC.test(c.type) ? "n" : "s") as ColumnType,
    key: false, masked: false, calc: false, formula: null, error: null,
  }));
}

/**
 * The columns and metrics the chart editor offers: every field of a data tab or range; for a pivot only the pivot's
 * rows, columns and values (a chart on a pivot may use nothing else, spec §5).
 */
export function chartEditorFields(args:
  | { kind: "tab" | "range"; columns: readonly SheetColumnMeta[]; sourceTab: SheetTab }
  | { kind: "pivot"; columns: readonly SheetColumnMeta[]; sourceTab: SheetTab; pivotTab: SheetTab },
): { columns: DatasetColumn[]; metrics: DatasetMetric[] } {
  const all = vizFields(args.columns, args.sourceTab);
  if (args.kind !== "pivot") return all;
  const settings = ((args.pivotTab.viz?.params as { settings?: Record<string, unknown> } | undefined)?.settings ?? {});
  const list = (key: string) => (Array.isArray(settings[key]) ? (settings[key] as unknown[]).filter((x): x is string => typeof x === "string") : []);
  const dims = new Set([...list("pivot.rows"), ...list("pivot.cols")]);
  const metrics = new Set(list("pivot.metrics"));
  return {
    columns: all.columns.filter(c => dims.has(c.column_name)),
    metrics: all.metrics.filter(m => metrics.has(m.metric_name)),
  };
}

// ---- A field the source no longer has (Review Focus 5) ----

function joinNames(names: string[]): string {
  if (names.length <= 1) return names.join("");
  return `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
}

/** "This chart uses Region, which is no longer in Revenue by region." — field ids named by their labels. */
export function missingFieldText(fields: readonly string[], columns: readonly SheetColumnMeta[], sourceName: string): string {
  const names = fields.map(f => columns.find(c => c.id === f)?.title ?? f);
  const verb = names.length > 1 ? "which are" : "which is";
  return `This chart uses ${joinNames(names)}, ${verb} no longer in ${sourceName}.`;
}

/** Whether a field or metric name refers to one of `fields` (`region`, or `sum:region`). */
function refersTo(value: unknown, fields: ReadonlySet<string>): boolean {
  if (typeof value !== "string") return false;
  if (fields.has(value)) return true;
  const at = value.indexOf(":");
  return at > 0 && fields.has(value.slice(at + 1));
}

/**
 * The params with every reference to `fields` taken out: spec dimensions, columns, metrics (`agg:field`), order,
 * rollup groups and temporal units, and settings values that name them (a list loses the entry; a single value loses
 * its key). Other strings — titles, labels — are kept. Returns a new object.
 */
export function removeFieldsFromParams(params: SheetViz["params"], fields: readonly string[]): SheetViz["params"] {
  const gone = new Set(fields);
  const out = structuredClone(params) as { spec?: Record<string, unknown>; settings?: Record<string, unknown> } & Record<string, unknown>;
  const spec = out.spec;
  if (spec !== undefined) {
    for (const key of ["metrics", "dimensions", "columns"]) {
      if (Array.isArray(spec[key])) spec[key] = (spec[key] as unknown[]).filter(v => !refersTo(v, gone));
    }
    if (Array.isArray(spec.orderby)) spec.orderby = (spec.orderby as unknown[]).filter(o => !(Array.isArray(o) && refersTo(o[0], gone)));
    if (Array.isArray(spec.rollup_groups)) {
      spec.rollup_groups = (spec.rollup_groups as unknown[])
        .map(g => (Array.isArray(g) ? g.filter(v => !refersTo(v, gone)) : g))
        .filter(g => !Array.isArray(g) || g.length > 0);
    }
    if (spec.temporal_units !== null && typeof spec.temporal_units === "object") {
      spec.temporal_units = Object.fromEntries(Object.entries(spec.temporal_units as Record<string, unknown>).filter(([k]) => !gone.has(k)));
    }
  }
  const settings = out.settings;
  if (settings !== undefined) {
    for (const [key, value] of Object.entries(settings)) {
      if (Array.isArray(value)) settings[key] = value.filter(v => !refersTo(v, gone));
      else if (refersTo(value, gone)) delete settings[key];
    }
  }
  return out as SheetViz["params"];
}
