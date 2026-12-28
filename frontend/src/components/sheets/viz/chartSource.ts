import type { SheetTab, VizSource, WorkbookDoc } from "@/api/generated/model";
import { sourceTabs } from "../doc/objects";
import { vizSourceOf } from "./vizTabs";

/** What the chart reads, resolved against the workbook's tabs, or why it cannot read anything. */
export type ChartSource =
  | { ok: true; kind: "tab" | "pivot" | "range"; openKey: string; sourceTab: SheetTab; pivotTab?: SheetTab; sourceName: string }
  | { ok: false; message: string; /** There was a source and it is gone; false: none was picked. */ gone: boolean };

const GONE: Record<"tab" | "pivot" | "range", string> = {
  tab: "The data tab this chart uses was deleted. Pick another source.",
  pivot: "The pivot this chart uses was deleted. Pick another source.",
  range: "The sheet this chart uses was deleted. Pick another source.",
};
/** The server's sentence for the same (`viz/mod.rs`, `CellsGone`). */
export const CELLS_GONE = "The cells this chart uses were deleted. Pick another source.";

export function resolveChartSource(source: VizSource | undefined, tabs: readonly SheetTab[]): ChartSource {
  const gone = (message: string): ChartSource => ({ ok: false, message, gone: true });
  if (source === undefined) return { ok: false, message: "Pick a source for this chart.", gone: false };
  const { kind, key } = vizSourceOf(source);
  const found = tabs.find(t => t.key === key);
  const foundKind = found === undefined ? undefined : (found.kind ?? "data");
  if (kind === "tab") {
    return found !== undefined && foundKind === "data" ? { ok: true, kind, openKey: key, sourceTab: found, sourceName: found.name } : gone(GONE.tab);
  }
  if (kind === "range") {
    if ("range" in source && source.range.gone === true) return gone(CELLS_GONE);
    return found !== undefined && foundKind === "sheet" ? { ok: true, kind, openKey: key, sourceTab: found, sourceName: found.name } : gone(GONE.range);
  }
  if (found === undefined || foundKind !== "pivot") return gone(GONE.pivot);
  // A chart on a pivot reads the pivot's own data tab; the pivot only narrows the fields.
  const pivotSource = found.viz?.source;
  const data = pivotSource !== undefined && "tab" in pivotSource ? tabs.find(t => t.key === pivotSource.tab) : undefined;
  if (data === undefined || (data.kind ?? "data") !== "data") return gone(`The data tab behind ${found.name} was deleted. Pick another source.`);
  return { ok: true, kind, openKey: data.key, sourceTab: data, pivotTab: found, sourceName: found.name };
}

/** Everything a chart of the workbook can read, each shaped as the tab it reads like: sheets, data tabs, connected tables and pivots. */
export function chartSourceTabs(doc: WorkbookDoc): SheetTab[] {
  const tabs = doc.tabs ?? [];
  const pivots = tabs.flatMap(t => (t.objects ?? []).flatMap((o): SheetTab[] => (o.type === "pivot" ? [{ key: o.id, name: o.name, kind: "pivot", viz: o.viz }] : [])));
  return [...tabs.filter(t => (t.kind ?? "data") !== "data"), ...sourceTabs(doc), ...pivots];
}
