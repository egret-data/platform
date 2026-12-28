/**
 * A chart on a sheet of its own and back (plan G5 T8, C3). Pure: the document in and out, so a move is one save and one undo step. The
 * chart keeps its id wherever it goes, because dashboards know it by that.
 */
import type { Anchor, SheetTab, WorkbookDoc } from "@/api/generated/model";
import { addTab, defaultTabName, newTabKey, removeTab, tabByKey, takenNames } from "../../doc/docOps";
import { fillTable, findObject, setObjects } from "../../doc/objects";
import type { ChartObjectDoc } from "./chartOps";
import { MAX_OBJECTS, SHEET_FULL } from "./insertChart";

/** Where a chart lands on a sheet it was not on before: B2. */
export const BACK_AT: Anchor = { r: 1, c: 1 };

/** The chart this sheet belongs to; null for any other sheet. */
export function ownSheetChart(tab: SheetTab | undefined): ChartObjectDoc | null {
  return tab?.objects?.find((o): o is ChartObjectDoc => o.type === "chart" && o.fill_sheet === true) ?? null;
}

function find(doc: WorkbookDoc, id: string): { host: SheetTab; chart: ChartObjectDoc } | null {
  const found = findObject(doc, id);
  return found?.object.type === "chart" ? { host: found.host, chart: found.object } : null;
}

const without = (tab: SheetTab, id: string) => setObjects(tab, (tab.objects ?? []).filter(o => o.id !== id));
const inPlace = (doc: WorkbookDoc, next: SheetTab): WorkbookDoc => ({ ...doc, tabs: (doc.tabs ?? []).map(t => (t.key === next.key ? next : t)) });

/** The chart alone on a new sheet named after it, which opens. Null when it is no chart, or has its own sheet already. */
export function moveToOwnSheet(doc: WorkbookDoc, id: string): { doc: WorkbookDoc; key: string } | null {
  const found = find(doc, id);
  if (found === null || found.chart.fill_sheet === true) return null;
  const { host, chart } = found;
  const key = newTabKey(doc);
  const own: ChartObjectDoc = { ...chart, anchor: { r: 0, c: 0 }, fill_sheet: true, home: { tab: host.key, anchor: chart.anchor } };
  return { key, doc: addTab(inPlace(doc, without(host, id)), { key, name: defaultTabName(chart.name, takenNames(doc)), kind: "sheet", objects: [own] }) };
}

/** Why a chart cannot come to this sheet, or null when it can. */
function whyNot(tab: SheetTab): string | null {
  const filling = fillTable(tab) ?? ownSheetChart(tab);
  if (filling !== null) return `“${filling.name}” fills this sheet.`;
  return (tab.objects?.length ?? 0) >= MAX_OBJECTS ? SHEET_FULL : null;
}

export interface BackPlace {
  key: string;
  name: string;
  why: string | null;
  /** The sheet the chart has now: it stays there, as a chart over cells. */
  own: boolean;
}

/** The sheets a chart could go to from its own: its own comes last and always works, so the chart is never stuck. */
export function backPlaces(doc: WorkbookDoc, id: string): BackPlace[] {
  const found = find(doc, id);
  if (found?.chart.fill_sheet !== true) return [];
  const others = (doc.tabs ?? []).filter(t => t.kind === "sheet" && t.key !== found.host.key);
  return [...others.map(t => ({ key: t.key, name: t.name, why: whyNot(t), own: false })), { key: found.host.key, name: found.host.name, why: null, own: true }];
}

/** The sheet the chart came from, when it is still there and has room for it. */
export function homeOf(doc: WorkbookDoc, id: string): SheetTab | null {
  const found = find(doc, id);
  if (found?.chart.fill_sheet !== true || found.chart.home == null) return null;
  const home = tabByKey(doc, found.chart.home.tab);
  return home !== undefined && home.kind === "sheet" && home.key !== found.host.key && whyNot(home) === null ? home : null;
}

/** The chart back at its old cell and size, or at B2 of the sheet chosen; the sheet it leaves goes. Null when that sheet cannot take it. */
export function moveBack(doc: WorkbookDoc, id: string, target?: string): WorkbookDoc | null {
  const found = find(doc, id);
  if (found?.chart.fill_sheet !== true) return null;
  const { host, chart } = found;
  const { fill_sheet: _fill, home, ...rest } = chart;
  if (target === host.key) return inPlace(doc, { ...host, objects: [{ ...rest, anchor: BACK_AT }] });
  const to = target === undefined ? homeOf(doc, id) : (tabByKey(doc, target) ?? null);
  if (to === null || to.kind !== "sheet" || whyNot(to) !== null) return null;
  const anchor = target === undefined ? home!.anchor : BACK_AT;
  const placed = inPlace(doc, { ...to, objects: [...(to.objects ?? []), { ...rest, anchor }] });
  return { ...removeTab(placed, host.key), active_tab: to.key };
}
