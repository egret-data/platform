import { pivotDescriptor, pivotFromParams, pivotToSettings, type PivotConfig } from "@/components/chart/viz/pivot";
import type { ShowValuesAs } from "@/components/chart/pivot/engine";
import type { AnyChartParams, QuerySpec } from "@/api/charts";
import type { ColumnType, FilterSpec, SheetViz } from "@/api/generated/model";
import { ALLOWED_AGGREGATES, COUNT_ROWS, metricName, type VizAggregate } from "./fields";

/** The four zones of a pivot tab (spec §4.1, plan Global Constraints). */
export type Zone = "rows" | "cols" | "values" | "filters";

export const PIVOT_LIMITS: Record<Zone, number> = { rows: 4, cols: 3, values: 10, filters: 10 };
const ZONE_LABEL: Record<Zone, string> = { rows: "Rows", cols: "Columns", values: "Values", filters: "Filters" };

/** `sheets.viz_max_rows` default; the server clamps to its own setting (spec §4.2). */
export const VIZ_ROW_LIMIT = 10_000;

/** A source field as the pane lists it: id, the label the viewer reads, its type, and the marks. */
export interface PivotField {
  id: string;
  label: string;
  type: ColumnType;
  /** Hidden on the data tab (a display choice; the field stays usable). */
  hidden: boolean;
  masked: boolean;
}

/** Result of an edit: the new viz, or a plain sentence saying why nothing changed. */
export type OpResult = { viz: SheetViz } | { problem: string };

export const DATE_UNITS = ["day", "week", "month", "quarter", "year"] as const;
const DEFAULT_DATE_UNIT = "month";

const AGG_LABEL: Record<VizAggregate, string> = {
  sum: "Sum", avg: "Average", min: "Min", max: "Max", count: "Count", count_distinct: "Count distinct",
};
const AGG_VERB: Record<VizAggregate, string> = {
  sum: "summed", avg: "averaged", min: "given a minimum", max: "given a maximum", count: "counted", count_distinct: "counted",
};

type Params = { version: 2; spec: QuerySpec; settings: Record<string, unknown> };

function paramsOf(viz: SheetViz): Params {
  const p = viz.params as Partial<Params>;
  return {
    version: 2,
    spec: { ...emptySpec(), ...(p.spec ?? {}) },
    settings: { ...(p.settings ?? {}) },
  };
}

function emptySpec(): QuerySpec {
  return { metrics: [], dimensions: [], columns: [], filters: [], orderby: [], row_limit: VIZ_ROW_LIMIT, rollup_groups: [] };
}

/** A new pivot tab's viz: Explore's v2 params with an empty pivot, no filters. */
export function emptyPivot(dataTab: string): SheetViz {
  return write({ source: { tab: dataTab }, viz_type: "pivot_table", params: {} as SheetViz["params"] }, {
    rows: [], cols: [], metrics: [], showRowTotals: true, showColTotals: true, condense: true,
  }, {});
}

export function pivotConfigOf(viz: SheetViz): PivotConfig {
  return pivotFromParams(viz.params as unknown as AnyChartParams);
}

function unitsOf(viz: SheetViz): Record<string, string> {
  return { ...(paramsOf(viz).spec.temporal_units ?? {}) };
}

/**
 * Writes a pivot config back as Explore's v2 params: settings through `pivotToSettings`, the spec through the pivot
 * descriptor's own `buildSpec` (so Explore and Sheets cannot drift). `spec.filters` is ALWAYS `[]` (spec S3-5); the
 * tab's filters stay in `viz.filters`.
 */
function write(viz: SheetViz, cfg: PivotConfig, units: Record<string, string>): SheetViz {
  const prev = paramsOf(viz);
  const spec = pivotDescriptor().buildSpec(cfg, { filters: [], rowLimit: VIZ_ROW_LIMIT, temporalUnits: units, orderby: [] });
  return {
    ...viz,
    params: {
      version: 2,
      spec: { ...prev.spec, ...spec, filters: [], temporal_units: spec.temporal_units ?? {}, columns: [] },
      settings: { ...prev.settings, ...pivotToSettings(cfg) },
    } as unknown as SheetViz["params"],
  };
}

const isDate = (t: ColumnType) => t === "d" || t === "ts";
const tooMany = (zone: Zone) => ({ problem: `A pivot can have at most ${PIVOT_LIMITS[zone]} fields in ${ZONE_LABEL[zone]}. Remove one first.` });

/** The aggregate a field gets when dropped on Values: Sum for numbers, Count for text, booleans and dates. */
export function defaultAggregate(type: ColumnType): VizAggregate {
  return ALLOWED_AGGREGATES[type][0]!;
}

/**
 * Adds `field` to a zone (`null` + `values` = Count of rows). A field already in the zone is ignored (same object
 * back); a field in Rows moves to Columns and back (a dimension is in one of them); a date field in Rows/Columns
 * starts at month. Filters are not added here: they need an operator and a value (`addFilterTo`).
 */
export function addToZone(viz: SheetViz, field: PivotField | null, zone: Exclude<Zone, "filters">, agg?: VizAggregate): OpResult {
  const cfg = pivotConfigOf(viz);
  if (zone === "values") {
    const name = field === null ? COUNT_ROWS : metricName(agg ?? defaultAggregate(field.type), field.id);
    if (field !== null && agg !== undefined && !ALLOWED_AGGREGATES[field.type].includes(agg)) return notAllowed(field, agg);
    if (cfg.metrics.includes(name)) return { viz };
    if (cfg.metrics.length >= PIVOT_LIMITS.values) return tooMany("values");
    return { viz: write(viz, { ...cfg, metrics: [...cfg.metrics, name] }, unitsOf(viz)) };
  }
  if (field === null) return { problem: "Pick a field to add." };
  const own = zone === "rows" ? cfg.rows : cfg.cols;
  if (own.includes(field.id)) return { viz };
  if (own.length >= PIVOT_LIMITS[zone]) return tooMany(zone);
  const next = { ...cfg, rows: cfg.rows.filter((x) => x !== field.id), cols: cfg.cols.filter((x) => x !== field.id) };
  next[zone] = [...next[zone], field.id];
  const units = unitsOf(viz);
  if (isDate(field.type) && units[field.id] === undefined) units[field.id] = DEFAULT_DATE_UNIT;
  return { viz: write(viz, next, units) };
}

/** Removes a dimension id (Rows/Columns) or a metric name (Values) and what hung on it: unit, sort, show-as. */
export function removeFromZone(viz: SheetViz, zone: Exclude<Zone, "filters">, idOrMetric: string): SheetViz {
  const cfg = pivotConfigOf(viz);
  const units = unitsOf(viz);
  if (zone === "values") {
    const showValuesAs = { ...(cfg.showValuesAs ?? {}) };
    delete showValuesAs[idOrMetric];
    return write(viz, { ...cfg, metrics: cfg.metrics.filter((m) => m !== idOrMetric), showValuesAs }, units);
  }
  delete units[idOrMetric];
  const sort = { ...(cfg.sort ?? {}) };
  delete sort[idOrMetric];
  const dimTotals = { ...(cfg.dimTotals ?? {}) };
  delete dimTotals[idOrMetric];
  return write(viz, { ...cfg, [zone]: cfg[zone].filter((x) => x !== idOrMetric), sort, dimTotals }, units);
}

function notAllowed(field: PivotField, agg: VizAggregate): { problem: string } {
  const pick = ALLOWED_AGGREGATES[field.type].map((a) => AGG_LABEL[a]);
  const list = pick.length > 1 ? `${pick.slice(0, -1).join(", ")} or ${pick[pick.length - 1]}` : pick[0]!;
  return { problem: `${field.label} cannot be ${AGG_VERB[agg]}. Pick ${list}.` };
}

/** Swaps the aggregate of a value in place (its position and its show-as stay). */
export function setAggregate(viz: SheetViz, metric: string, agg: VizAggregate, fields: readonly PivotField[]): OpResult {
  const id = metric.slice(metric.indexOf(":") + 1);
  const field = fields.find((x) => x.id === id);
  if (field === undefined) return { problem: "That field is no longer in the source. Remove it from Values." };
  if (!ALLOWED_AGGREGATES[field.type].includes(agg)) return notAllowed(field, agg);
  const next = metricName(agg, id);
  const cfg = pivotConfigOf(viz);
  if (next === metric) return { viz };
  if (cfg.metrics.includes(next)) return { problem: `${AGG_LABEL[agg]} of ${field.label} is already in Values.` };
  const showValuesAs = { ...(cfg.showValuesAs ?? {}) };
  if (showValuesAs[metric] !== undefined) {
    showValuesAs[next] = showValuesAs[metric]!;
    delete showValuesAs[metric];
  }
  return { viz: write(viz, { ...cfg, metrics: cfg.metrics.map((m) => (m === metric ? next : m)), showValuesAs }, unitsOf(viz)) };
}

export function setShowAs(viz: SheetViz, metric: string, mode: ShowValuesAs): OpResult {
  const cfg = pivotConfigOf(viz);
  if (!cfg.metrics.includes(metric)) return { problem: "That value is not in the pivot." };
  const showValuesAs = { ...(cfg.showValuesAs ?? {}) };
  if (mode === "value") delete showValuesAs[metric];
  else showValuesAs[metric] = mode;
  return { viz: write(viz, { ...cfg, showValuesAs }, unitsOf(viz)) };
}

/** Date grouping of a date field already in Rows or Columns: day … year (spec §4.1). */
export function setDateUnit(viz: SheetViz, fieldId: string, unit: string): OpResult {
  const cfg = pivotConfigOf(viz);
  if (!cfg.rows.includes(fieldId) && !cfg.cols.includes(fieldId)) return { problem: "Add the field to Rows or Columns first." };
  if (!(DATE_UNITS as readonly string[]).includes(unit)) return { problem: "Group dates by day, week, month, quarter or year." };
  if (unitsOf(viz)[fieldId] === undefined) return { problem: "Only date fields can be grouped." };
  return { viz: write(viz, cfg, { ...unitsOf(viz), [fieldId]: unit }) };
}

/** One filter per field (a new one replaces the old), in `viz.filters` only. */
export function addFilterTo(viz: SheetViz, filter: FilterSpec): OpResult {
  const rest = (viz.filters ?? []).filter((x) => x.column !== filter.column);
  if (rest.length >= PIVOT_LIMITS.filters) return tooMany("filters");
  const filters = [...rest, filter].sort((a, b) => a.column.localeCompare(b.column));
  return { viz: { ...write(viz, pivotConfigOf(viz), unitsOf(viz)), filters } };
}

export function removeFilterFrom(viz: SheetViz, column: string): SheetViz {
  return { ...write(viz, pivotConfigOf(viz), unitsOf(viz)), filters: (viz.filters ?? []).filter((x) => x.column !== column) };
}

/** The pivot with each value's column headed by what it measures ("Sum of Revenue"): the server writes the heading into a cell. */
export function withValueTitles(viz: SheetViz, titleOf: (metric: string) => string): SheetViz {
  const params = paramsOf(viz);
  const metrics = pivotConfigOf(viz).metrics;
  const before = (params.settings.column_settings ?? {}) as Record<string, object>;
  // The settings of a value that was taken out go with it; a column that is not a value keeps its own.
  const kept = Object.fromEntries(Object.entries(before).filter(([name]) => !name.includes(":")));
  const titled = Object.fromEntries(metrics.map((m) => [m, { ...before[m], column_title: titleOf(m) }]));
  return { ...viz, params: { ...params, settings: { ...params.settings, column_settings: { ...kept, ...titled } } } as unknown as SheetViz["params"] };
}

/**
 * A presentation edit that never changes the query: totals, collapsed groups, sort, widths, show-as. The spec is
 * rebuilt from the same fields, so it comes out identical (the descriptor keeps presentation out of it).
 */
export function patchPivot(viz: SheetViz, patch: Partial<PivotConfig>): SheetViz {
  return write(viz, { ...pivotConfigOf(viz), ...patch }, unitsOf(viz));
}
