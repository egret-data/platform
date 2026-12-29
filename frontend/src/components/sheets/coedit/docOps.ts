// Co-editing T14: the operations of each change the editor makes to the workbook document today
// (tabs, duplicate, rename, move, delete, drill sheet, and a chart's own sheet and back).
import type { SheetObject, SheetTab, WorkbookDoc } from "@/api/generated/model";
import type { CellOp } from "../grid/sheet/types";

/** A document change this client cannot turn into ops: tests fail on it, and it is never a silent PUT. */
export class UnmappedDocEdit extends Error {
  constructor(reason: string) {
    super(reason);
    this.name = "UnmappedDocEdit";
  }
}

/** Tabs and a chart's own sheet: the ops a batch must not mix with any other op. */
export function isSheetOp(op: CellOp): boolean {
  return op.op === "tab_insert" || op.op === "tab_duplicate" || op.op === "tab_rename" || op.op === "tab_move" || op.op === "tab_delete" || op.op === "tab_restore" || op.op === "chart_own_sheet" || op.op === "chart_move_back";
}

/** Splits ops so a request that carries a sheet op carries sheet ops only (the contract's T8 rule), keeping order. */
export function splitOpsByKind(ops: readonly CellOp[]): CellOp[][] {
  const out: CellOp[][] = [];
  let current: CellOp[] = [];
  let currentSheet: boolean | null = null;
  for (const op of ops) {
    const sheet = isSheetOp(op);
    if (currentSheet !== null && sheet !== currentSheet) {
      out.push(current);
      current = [];
    }
    current.push(op);
    currentSheet = sheet;
  }
  if (current.length > 0) out.push(current);
  return out;
}

function deepEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    return a.every((value, i) => deepEqual(value, b[i]));
  }
  const ao = a as Record<string, unknown>;
  const bo = b as Record<string, unknown>;
  const keys = new Set([...Object.keys(ao), ...Object.keys(bo)]);
  for (const key of keys) if (!deepEqual(ao[key], bo[key])) return false;
  return true;
}

const tabsOf = (doc: WorkbookDoc): SheetTab[] => doc.tabs ?? [];
const objectsOf = (tab: SheetTab): SheetObject[] => tab.objects ?? [];
/** Equal documents apart from `active_tab` (which each browser keeps its own in co-edit mode). */
export function sameDocument(a: WorkbookDoc, b: WorkbookDoc): boolean {
  return deepEqual({ ...a, active_tab: "" }, { ...b, active_tab: "" });
}

function withoutKeys<T extends Record<string, unknown>>(value: T, keys: readonly string[]): T {
  const out = { ...value } as Record<string, unknown>;
  for (const key of keys) delete out[key];
  return out as T;
}

function chartObjectOf(objects: readonly SheetObject[], hostKey: string): { index: number; object: Extract<SheetObject, { type: "chart" }> } | null {
  if (objects.length !== 1) return null;
  const object = objects[0]!;
  if (object.type !== "chart" || object.fill_sheet !== true) return null;
  void hostKey;
  return { index: 0, object };
}

/** A chart that moved from one sheet to own sheet, or back, is handled before the generic object diff. */
interface ChartMoves {
  own: { id: string; key: string; name: string }[];
  back: { id: string; to_tab: string; anchor: { r: number; c: number } }[];
  handledChartIds: Set<string>;
}

function chartMoves(before: SheetTab[], after: SheetTab[]): ChartMoves {
  const beforeByKey = new Map(before.map(t => [t.key, t]));
  const afterByKey = new Map(after.map(t => [t.key, t]));
  const moves: ChartMoves = { own: [], back: [], handledChartIds: new Set() };
  for (const tab of after) {
    const prev = beforeByKey.get(tab.key);
    if (prev !== undefined) continue;
    const own = chartObjectOf(objectsOf(tab), tab.key);
    if (own === null) continue;
    const id = own.object.id;
    const host = before.find(t => t.key !== tab.key && objectsOf(t).some(o => o.id === id));
    if (host === undefined) continue;
    // The host lost the chart, and nothing else about the new sheet looks like a copy of another tab.
    moves.own.push({ id, key: tab.key, name: tab.name });
    moves.handledChartIds.add(id);
  }
  for (const tab of before) {
    if (afterByKey.has(tab.key)) continue;
    const own = chartObjectOf(objectsOf(tab), tab.key);
    if (own === null) continue;
    const id = own.object.id;
    const target = after.find(t => t.key !== tab.key && objectsOf(t).some(o => o.id === id && o.type === "chart" && o.fill_sheet !== true));
    if (target === undefined) continue;
    const chart = objectsOf(target).find(o => o.id === id && o.type === "chart") as Extract<SheetObject, { type: "chart" }>;
    moves.back.push({ id, to_tab: target.key, anchor: { ...chart.anchor } });
    moves.handledChartIds.add(id);
  }
  return moves;
}

function sameTabFields(a: SheetTab, b: SheetTab): boolean {
  return deepEqual(
    withoutKeys(a as unknown as Record<string, unknown>, ["key", "name", "objects", "active_tab"]),
    withoutKeys(b as unknown as Record<string, unknown>, ["key", "name", "objects", "active_tab"]),
  );
}

function objectShape(object: SheetObject, hostKey: string): unknown {
  const copy = structuredClone(object) as unknown as Record<string, unknown>;
  delete copy.id;
  delete copy.name;
  delete copy.cond_formats;
  const viz = copy.viz as { source?: { range?: { tab?: string } } } | undefined;
  if (viz?.source?.range?.tab === hostKey) viz.source.range.tab = "\u0000host";
  return copy;
}

function isDuplicateOf(source: SheetTab, copy: SheetTab): boolean {
  if (!sameTabFields(source, copy)) return false;
  const base = source.name.trim().toLowerCase();
  const copyName = copy.name.trim().toLowerCase();
  if (base !== "" && copyName !== base && !copyName.startsWith(`${base} (`)) return false;
  const so = objectsOf(source);
  const co = objectsOf(copy);
  if (so.length !== co.length) return false;
  return so.every((object, i) => deepEqual(objectShape(object, source.key), objectShape(co[i]!, copy.key)));
}

function duplicateIds(source: SheetTab, copy: SheetTab): Record<string, string> {
  const ids: Record<string, string> = {};
  const so = objectsOf(source);
  const co = objectsOf(copy);
  for (let i = 0; i < so.length; i++) ids[so[i]!.id] = co[i]!.id;
  return ids;
}

function simulateMove(keys: string[], key: string, index: number): string[] {
  const from = keys.indexOf(key);
  if (from < 0) return keys;
  const out = [...keys];
  out.splice(from, 1);
  out.splice(Math.max(0, Math.min(out.length, index)), 0, key);
  return out;
}

/** Ops for the `active_tab`-only change a sheet switch makes: none. */
function orderOps(before: string[], after: string[]): CellOp[] {
  if (deepEqual(before, after)) return [];
  let current = [...before];
  const ops: CellOp[] = [];
  for (const key of before) {
    for (let index = 0; index < after.length; index++) {
      if (deepEqual(simulateMove(before, key, index), after)) return [{ op: "tab_move", key, index }];
    }
  }
  // More than one move: place each tab of `after` from the left.
  for (let i = 0; i < after.length && !deepEqual(current, after); i++) {
    if (current[i] === after[i]) continue;
    const key = after[i]!;
    current = simulateMove(current, key, i);
    ops.push({ op: "tab_move", key, index: i });
  }
  if (!deepEqual(current, after)) throw new UnmappedDocEdit("The tab order change is not one tab move");
  return ops;
}

/**
 * The ops of one document change (`doc/docOps.ts`, `ownSheet.ts`). `active_tab` is not shared (C9), so a sheet switch
 * maps to nothing. A change this client cannot express throws `UnmappedDocEdit`: it is never saved with a silent PUT.
 */
export function toOps(before: WorkbookDoc, after: WorkbookDoc): CellOp[] {
  if (before.schema !== after.schema) throw new UnmappedDocEdit("Document schema changes are not sheet operations");
  const beforeTabs = tabsOf(before);
  const afterTabs = tabsOf(after);
  const beforeKeys = beforeTabs.map(t => t.key);
  const afterKeys = afterTabs.map(t => t.key);
  const beforeByKey = new Map(beforeTabs.map(t => [t.key, t]));
  const afterByKey = new Map(afterTabs.map(t => [t.key, t]));

  const moves = chartMoves(beforeTabs, afterTabs);
  const ops: CellOp[] = [];
  const sheetOps: CellOp[] = [];
  const chartBackByTab = new Map<string, Set<string>>();
  for (const back of moves.back) {
    const at = chartBackByTab.get(back.to_tab) ?? new Set<string>();
    at.add(back.id);
    chartBackByTab.set(back.to_tab, at);
  }
  const ownChartTabs = new Set(moves.own.map(m => m.key));
  const backChartTabs = new Set(
    beforeTabs
      .filter(t => !afterByKey.has(t.key) && chartObjectOf(objectsOf(t), t.key) !== null && moves.back.some(b => b.id === chartObjectOf(objectsOf(t), t.key)!.object.id))
      .map(t => t.key),
  );

  // Sheet ops: chart own sheets, tab deletes, tab inserts/duplicates, renames, moves.
  for (const move of moves.own) sheetOps.push({ op: "chart_own_sheet", id: move.id, key: move.key, name: move.name });
  for (const move of moves.back) sheetOps.push({ op: "chart_move_back", id: move.id, to_tab: move.to_tab, anchor: move.anchor });

  for (const tab of beforeTabs) {
    if (afterByKey.has(tab.key) || backChartTabs.has(tab.key)) continue;
    sheetOps.push({ op: "tab_delete", key: tab.key });
  }

  for (const tab of afterTabs) {
    if (beforeByKey.has(tab.key) || ownChartTabs.has(tab.key)) continue;
    const index = afterTabs.findIndex(t => t.key === tab.key);
    const source = beforeTabs.find(t => t.key !== tab.key && isDuplicateOf(t, tab));
    if (source !== undefined) {
      sheetOps.push({ op: "tab_duplicate", from: source.key, key: tab.key, name: tab.name, ids: duplicateIds(source, tab) });
      continue;
    }
    if (tab.kind !== "sheet") throw new UnmappedDocEdit(`A new ${tab.kind ?? "data"} tab is not a sheet operation`);
    const emptyFields = deepEqual(
      withoutKeys(tab as unknown as Record<string, unknown>, ["key", "name", "kind", "objects", "content"]),
      {},
    );
    if (!emptyFields) throw new UnmappedDocEdit("A new tab with fields other than a sheet's is not a sheet operation");
    sheetOps.push({ op: "tab_insert", key: tab.key, name: tab.name, index, ...(tab.content == null ? {} : { content: tab.content }) });
    for (const object of objectsOf(tab)) {
      ops.push({ op: "object_insert", tab: tab.key, object });
    }
  }

  for (const tab of afterTabs) {
    const prev = beforeByKey.get(tab.key);
    if (prev === undefined || prev.name === tab.name) continue;
    sheetOps.push({ op: "tab_rename", key: tab.key, name: tab.name });
  }

  const sameKeys = beforeKeys.length === afterKeys.length && beforeKeys.every(k => afterByKey.has(k));
  if (sameKeys) sheetOps.push(...orderOps(beforeKeys, afterKeys));

  // Object changes on tabs that stay (and tab fields that are not a name): throw when not representable.
  for (const tab of afterTabs) {
    const prev = beforeByKey.get(tab.key);
    if (prev === undefined) continue;
    if (!sameTabFields(prev, tab)) throw new UnmappedDocEdit(`The fields of sheet "${tab.name}" cannot be changed as one op here`);
    const renamed = prev.name !== tab.name;
    const prevObjects = new Map(objectsOf(prev).map(o => [o.id, o]));
    const nextObjects = new Map(objectsOf(tab).map(o => [o.id, o]));
    const chartBackHandled = chartBackByTab.get(tab.key) ?? new Set<string>();
    for (const [id, object] of nextObjects) {
      const was = prevObjects.get(id);
      if (was === undefined) {
        if (chartBackHandled.has(id) || moves.handledChartIds.has(id)) continue;
        ops.push({ op: "object_insert", tab: tab.key, object });
        continue;
      }
      if (deepEqual(was, object)) continue;
      if (renamed && was.type === "table" && was.fill_sheet === true && was.name === prev.name && object.type === "table" && object.name === tab.name) {
        const { name: _beforeName, ...restBefore } = was as unknown as Record<string, unknown>;
        const { name: _afterName, ...restAfter } = object as unknown as Record<string, unknown>;
        if (deepEqual(restBefore, restAfter)) continue;
      }
      ops.push({ op: "object_update", tab: tab.key, object });
    }
    for (const id of prevObjects.keys()) {
      if (nextObjects.has(id)) continue;
      if (chartBackHandled.has(id) || moves.handledChartIds.has(id)) continue;
      ops.push({ op: "object_delete", tab: tab.key, id });
    }
  }

  // Objects on existing sheets go before a sheet op; objects of a new sheet go with its insert after it.
  const addedTabs = new Set(afterTabs.filter(t => !beforeByKey.has(t.key)).map(t => t.key));
  const onNewTab = (op: CellOp): boolean => op.op === "object_insert" && addedTabs.has(op.tab ?? "");
  return [...ops.filter(op => !onNewTab(op)), ...sheetOps, ...ops.filter(onNewTab)];
}
