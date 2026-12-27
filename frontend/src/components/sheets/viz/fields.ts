import type { DatasetColumn, DatasetMetric } from "@/api/datasets";
import type { AnyChartParams } from "@/api/charts";
import { shellSettings, withShellColumnSettings } from "@/components/chart/viz/renderConfig";
import type { ColumnType, SheetColumnMeta, SheetTab } from "@/api/generated/model";

/** Aggregates a Values zone can use (spec §4.1); the wire names of `agg` in `agg:column_id`. */
export type VizAggregate = "sum" | "avg" | "min" | "max" | "count" | "count_distinct";

/** Per field type, the allowed aggregates in menu order, default first (spec §4.1). */
export const ALLOWED_AGGREGATES: Record<ColumnType, readonly VizAggregate[]> = {
  n: ["sum", "avg", "min", "max", "count", "count_distinct"],
  s: ["count", "count_distinct"],
  b: ["count", "count_distinct"],
  d: ["count", "count_distinct", "min", "max"],
  ts: ["count", "count_distinct", "min", "max"],
};

/** The metric that counts rows (`count:*`), always offered. */
export const COUNT_ROWS = "count:*";

const AGGREGATE_LABEL: Record<VizAggregate, string> = {
  sum: "Sum",
  avg: "Average",
  min: "Min",
  max: "Max",
  count: "Count",
  count_distinct: "Count distinct",
};

const COLUMN_TYPE: Record<ColumnType, { data_type: string; type_generic: string }> = {
  n: { data_type: "double", type_generic: "numeric" },
  s: { data_type: "varchar", type_generic: "string" },
  b: { data_type: "boolean", type_generic: "boolean" },
  d: { data_type: "date", type_generic: "temporal" },
  ts: { data_type: "timestamp", type_generic: "temporal" },
};

/** What an aggregate returns: counts are whole, sum/avg are decimal, min/max keep the column's own type. */
function metricType(agg: VizAggregate, column: ColumnType): { data_type: string; type_generic: string } {
  if (agg === "count" || agg === "count_distinct") return { data_type: "bigint", type_generic: "numeric" };
  if (agg === "sum" || agg === "avg") return { data_type: "double", type_generic: "numeric" };
  return COLUMN_TYPE[column];
}

/** `agg:id`, the metric name the server resolves (spec §3 S3-4). */
export function metricName(agg: VizAggregate, columnId: string): string {
  return `${agg}:${columnId}`;
}

/**
 * The source data tab's columns as the viewer sees them (spec §4.1), shaped for Explore's editor: columns by id
 * (label from the tab, else the column's title) and one metric per allowed aggregate, named `agg:id` and worded
 * "Sum of Revenue". The editor never sees SQL, so every `expression` is empty. Hidden columns stay listed (hiding is a
 * display choice) with "hidden in <tab>"; a column the viewer reads masked says so and keeps its aggregates, so what
 * the engine does with it is the server's to warn about, not the picker's to guess.
 */
export function vizFields(
  columns: readonly SheetColumnMeta[],
  tab: SheetTab,
): { columns: DatasetColumn[]; metrics: DatasetMetric[] } {
  const settings = new Map((tab.columns ?? []).map((c) => [c.id, c]));
  const outColumns: DatasetColumn[] = [];
  const outMetrics: DatasetMetric[] = [];
  const addMetric = (name: string, verbose: string, type: { data_type: string; type_generic: string }) => {
    outMetrics.push({
      id: name, metric_name: name, expression: "", ...type, verbose_name: verbose, description: "",
      ordinal: outMetrics.length, format: "", certified: false, certified_by: "", certification_details: "",
    });
  };

  columns.forEach((column, ordinal) => {
    const setting = settings.get(column.id);
    const label = setting?.label ? setting.label : column.title;
    const marks = [
      setting?.hidden ? `hidden in ${tab.name}` : "",
      column.masked === true ? "masked for you" : "",
    ].filter(Boolean);
    outColumns.push({
      column_name: column.id, ...COLUMN_TYPE[column.type], is_temporal: column.type === "d" || column.type === "ts",
      ordinal, expression: "", verbose_name: label, description: marks.join(" · "), is_calculated: column.calc,
      groupby: true, filterable: true, format: "", semantic_type: "",
    });
    for (const agg of ALLOWED_AGGREGATES[column.type]) {
      addMetric(metricName(agg, column.id), `${AGGREGATE_LABEL[agg]} of ${label}`, metricType(agg, column.type));
    }
  });
  addMetric(COUNT_ROWS, "Count of rows", { data_type: "bigint", type_generic: "numeric" });
  return { columns: outColumns, metrics: outMetrics };
}

/** What the values of `agg:id` are called: "Sum of Revenue" when the source's columns are known, else worded from the name. */
export function metricTitle(name: string, columns: readonly SheetColumnMeta[], tab: SheetTab | undefined): string {
  const known = tab === undefined ? undefined : vizFields(columns, tab).metrics.find((m) => m.metric_name === name);
  return known?.verbose_name || derivedMetricTitle(name) || name;
}

/** "Sum of amount" for `sum:amount`, "Count of rows" for `count:*`; undefined for a name that is not `agg:id`. */
function derivedMetricTitle(name: string): string | undefined {
  const at = name.indexOf(":");
  if (at < 0) return undefined;
  const agg = name.slice(0, at);
  const id = name.slice(at + 1);
  if (!Object.hasOwn(AGGREGATE_LABEL, agg) || id === "") return undefined;
  return id === "*" ? "Count of rows" : `${AGGREGATE_LABEL[agg as VizAggregate]} of ${id}`;
}

/**
 * The chart params with every `agg:id` result column titled by what it measures, so the axis and legend read
 * "Sum of Revenue" and not `sum:revenue`. `metrics` (the picker's own labels, from `vizFields`) win when known; a
 * tile that only has the result's column names derives the wording from the name. A title the author set on the
 * chart stays; params are returned as they are when nothing needs a title.
 */
export function withMetricTitles(
  params: AnyChartParams,
  resultColumns: readonly { name: string }[],
  metrics: readonly DatasetMetric[] = [],
): AnyChartParams {
  const known = new Map(metrics.map((m) => [m.metric_name, m.verbose_name ?? ""]));
  const own = shellSettings(params).columnSettings;
  const next = { ...own };
  let changed = false;
  for (const { name } of resultColumns) {
    if (own[name]?.column_title) continue;
    const title = known.get(name) || derivedMetricTitle(name);
    if (title === undefined) continue;
    next[name] = { ...own[name], column_title: title };
    changed = true;
  }
  return changed ? withShellColumnSettings(params, next) : params;
}
