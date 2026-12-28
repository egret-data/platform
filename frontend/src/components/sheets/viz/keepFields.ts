import type { SheetViz } from "@/api/generated/model";
import type { ChartEditorFields } from "./ChartEditor";
import { removeFieldsFromParams } from "./vizTabs";

const strings = (value: unknown): string[] => (Array.isArray(value) ? value.filter((x): x is string => typeof x === "string") : typeof value === "string" ? [value] : []);
const namesOf = (f: ChartEditorFields | null) => new Set([...(f?.columns ?? []).map(c => c.column_name), ...(f?.metrics ?? []).map(m => m.metric_name)]);

/** The fields and values the params name: everything in the spec, and what else in the settings the old source had (a colour or size field). */
function used(params: SheetViz["params"], old: ReadonlySet<string>): string[] {
  const { spec = {}, settings = {} } = params as { spec?: Record<string, unknown>; settings?: Record<string, unknown> };
  const inSpec = [
    ...["dimensions", "columns", "metrics"].flatMap(k => strings(spec[k])),
    ...(Array.isArray(spec.orderby) ? spec.orderby.flatMap(o => (Array.isArray(o) ? strings(o[0]) : [])) : []),
    ...Object.keys((spec.temporal_units as object | null | undefined) ?? {}),
  ];
  return [...new Set([...inSpec, ...Object.values(settings).flatMap(strings).filter(x => old.has(x))])];
}

/**
 * The params on another source: the fields it has too stay, the others are taken out and named as the person knew them. A sum of a
 * column that holds text there goes as well.
 */
export function keepFields(params: SheetViz["params"], from: ChartEditorFields | null, to: ChartEditorFields): { params: SheetViz["params"]; lost: string[] } {
  const has = namesOf(to);
  const gone = used(params, namesOf(from)).filter(name => !has.has(name));
  if (gone.length === 0) return { params, lost: [] };
  const title = (name: string) => from?.columns.find(c => c.column_name === name)?.verbose_name || from?.metrics.find(m => m.metric_name === name)?.verbose_name || name;
  return { params: removeFieldsFromParams(params, gone), lost: [...new Set(gone.map(title))] };
}
