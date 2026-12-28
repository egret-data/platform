/**
 * Tables, pivots and charts anchored on sheets (document schema 2). Pure functions over the document; every change of an object
 * is a cell op, so nothing here edits one: `withObjects` only takes over what the server answered.
 */
import type { CellRange, PivotExtent, SheetObject, SheetTab, TabObjects, WorkbookDoc } from "@/api/generated/model";
import { defaultTabName, takenIds, takenNames } from "./docOps";

export type TableObject = Extract<SheetObject, { type: "table" }>;

/** The server's sheet limits (`content.rs`), which a `fill_sheet` table covers. */
const SHEET_LIMITS = { rows: 100_000, cols: 702 };

/** Every connected table, in document order, with the sheet it sits on. */
export function tableObjects(doc: WorkbookDoc): { host: SheetTab; table: TableObject }[] {
  return (doc.tabs ?? []).flatMap(host => (host.objects ?? []).flatMap(o => (o.type === "table" ? [{ host, table: o }] : [])));
}

/** The connected tables among these that stand over cells: not the one that fills its sheet, which is read and exported as a data tab. */
export function tablesOverCells(objects: readonly SheetObject[] | null | undefined): TableObject[] {
  return (objects ?? []).filter((o): o is TableObject => o.type === "table" && o.fill_sheet !== true);
}

/** The object with this id and its sheet. A sheet's own key never names the object in it. */
export function findObject(doc: WorkbookDoc, id: string): { host: SheetTab; object: SheetObject } | null {
  for (const host of doc.tabs ?? []) {
    const object = host.objects?.find(o => o.id === id);
    if (object !== undefined) return { host, object };
  }
  return null;
}

/** What a pivot, a chart or a formula can read rows from: schema-1 data tabs, and tables shaped as data tabs (key = object id). */
export function sourceTabs(doc: WorkbookDoc): SheetTab[] {
  return (doc.tabs ?? []).flatMap(tab => {
    if (tab.kind === "data") return [tab];
    return (tab.objects ?? []).flatMap((o): SheetTab[] => {
      return o.type === "table" ? [tableTab(o)] : [];
    });
  });
}

/** A connected table shaped as the data tab it reads like (key = object id): its columns, order, sort and filters. */
export function tableTab(table: TableObject): SheetTab {
  const { type: _type, id, anchor: _anchor, size: _size, fill_sheet: _fill, styles: _styles, ...rest } = table;
  return { key: id, kind: "data", ...rest };
}

/** The table that fills this sheet, which then shows as a data tab does; null for a sheet of cells. */
export function fillTable(tab: SheetTab | undefined): TableObject | null {
  return tab?.kind === "sheet" ? (tab.objects?.find((o): o is TableObject => o.type === "table" && o.fill_sheet === true) ?? null) : null;
}

/** The table after a change of the data tab it reads like (`tableTab`): its place, size and looks stay. */
export function editTable(table: TableObject, change: (tab: SheetTab) => SheetTab): TableObject {
  const before = tableTab(table);
  const after = change(before);
  if (after === before) return table;
  const { name, columns, order, sort, filters, calculated, frozen } = after;
  const own = Object.fromEntries(Object.entries({ columns, order, sort, filters, calculated, frozen }).filter(([, v]) => v !== undefined));
  return { ...table, name, ...own };
}

/**
 * The table of a filled sheet as a table over its cells. A migrated data tab never had a width, so the server gave it one column:
 * it then starts as wide as what it shows, and never wider than that.
 */
export function unfilled(table: TableObject, shownColumns: number): TableObject {
  const cols = table.size.cols === 1 ? shownColumns : Math.min(table.size.cols, shownColumns);
  return { ...table, fill_sheet: false, size: { ...table.size, cols: Math.max(1, Math.min(500, cols)) } };
}

/** The first `oN` that no tab key and no object id uses: routes take either as the same path part. */
export function newObjectId(doc: WorkbookDoc): string {
  const used = takenIds(doc);
  for (let n = 1; ; n++) if (!used.has(`o${n}`)) return `o${n}`;
}

/** `base` made into a valid table name that no sheet and no table has, in any case (`Orders[Amount]` must name one thing). */
export function uniqueTableName(doc: WorkbookDoc, base: string): string {
  return defaultTabName(base, takenNames(doc));
}

/**
 * The cells an object covers: a table's caption, header and data rows; a pivot's output, whose size (`extent`) is each viewer's own
 * and never in the document (one cell without it); null for a chart.
 */
export function footprintOf(o: SheetObject, extent?: PivotExtent | null): CellRange | null {
  if (o.type === "chart") return null;
  const { r, c } = o.anchor;
  if (o.type === "pivot") return { r0: r, c0: c, r1: r + Math.max(1, extent?.rows ?? 1) - 1, c1: c + Math.max(1, extent?.cols ?? 1) - 1 };
  if (o.fill_sheet === true) return { r0: 0, c0: 0, r1: SHEET_LIMITS.rows - 1, c1: SHEET_LIMITS.cols - 1 };
  return { r0: r, c0: c, r1: r + o.size.rows + 1, c1: c + Math.max(1, o.size.cols) - 1 };
}

/** The sheet with these objects; the same sheet when they are the ones it has. */
export function setObjects(tab: SheetTab, objects: readonly SheetObject[]): SheetTab {
  if (tab.objects === objects || (objects.length === 0 && tab.objects === undefined)) return tab;
  const { objects: _old, ...rest } = tab;
  return objects.length === 0 ? rest : { ...rest, objects: [...objects] };
}

/** The document with the objects of the named sheets replaced (a reply lists a changed sheet's objects in full). */
export function withObjects(doc: WorkbookDoc, changed: readonly TabObjects[]): WorkbookDoc {
  if (doc.schema !== 2 || changed.length === 0) return doc;
  const by = new Map(changed.map(c => [c.tab, c.objects] as const));
  let moved = false;
  const tabs = (doc.tabs ?? []).map(tab => {
    const objects = by.get(tab.key);
    const next = objects === undefined ? tab : setObjects(tab, objects);
    if (next !== tab) moved = true;
    return next;
  });
  return moved ? { ...doc, tabs } : doc;
}

/**
 * The same for a document that is not what the server holds (typed on since, waiting to be saved, or an undo step). `held`: the document
 * the server had before the reply. Only what the reply changed is taken over: a table, pivot or chart this document removed stays
 * removed, one it brought back stays, and so does a name it gave.
 */
export function withObjectsOver(doc: WorkbookDoc, held: WorkbookDoc, changed: readonly TabObjects[]): WorkbookDoc {
  const merged = changed.map(({ tab, objects }): TabObjects => {
    const own = new Map((doc.tabs?.find(t => t.key === tab)?.objects ?? []).map(o => [o.id, o] as const));
    const before = new Map((held.tabs?.find(t => t.key === tab)?.objects ?? []).map(o => [o.id, o] as const));
    const taken = objects.filter(o => own.has(o.id) || !before.has(o.id)).map(o => {
      const [mine, old] = [own.get(o.id), before.get(o.id)];
      return mine === undefined || old === undefined || mine.name === old.name ? o : { ...o, name: mine.name };
    });
    return { tab, objects: [...taken, ...[...own.values()].filter(o => !before.has(o.id) && !objects.some(x => x.id === o.id))] };
  });
  return withObjects(doc, merged);
}

/** The save that moved the workbook to schema 2: what was sent, what the server made of it, and host keys given here to tabs it did not have. */
export interface SchemaMove {
  before: WorkbookDoc;
  after: WorkbookDoc;
  hosts: Map<string, string>;
}

/**
 * A schema-1 document of the same workbook (typed while that save was on its way, or an undo step from before it) as schema 2:
 * the server's host sheets, and this document's own names, order, columns, sort and filters. Mirrors `doc::upgrade` on the server.
 */
export function toSchema2(doc: WorkbookDoc, move: SchemaMove): WorkbookDoc {
  if (doc.schema !== 1) return doc;
  const { before, after, hosts } = move;
  const tabs = doc.tabs ?? [];
  const names: { name: string }[] = tabs.filter(t => t.kind === "sheet").map(t => ({ name: t.name }));
  const hostOf = new Map<string, string>();
  const made = tabs.map((tab): SheetTab => {
    if (tab.kind === "sheet") return tab;
    const known = findObject(after, tab.key);
    let key = known?.host.key ?? hosts.get(tab.key);
    if (key === undefined) {
      const used = new Set([...takenIds(before), ...takenIds(after), ...takenIds(doc), ...hosts.values()]);
      let n = 1;
      while (used.has(`s${n}`)) n++;
      key = `s${n}`;
      hosts.set(tab.key, key);
    }
    hostOf.set(tab.key, key);
    const sent = before.tabs?.find(t => t.key === tab.key);
    const name = known !== null && sent?.name === tab.name ? known.host.name : defaultTabName(tab.name, names);
    names.push({ name });
    const { objects: _objects, ...host } = known?.host ?? { key, kind: "sheet" as const };
    return { ...host, key, name, kind: "sheet", objects: [objectOf(tab, name, known?.object ?? null)] };
  });
  return { ...doc, schema: 2, tabs: made, active_tab: hostOf.get(doc.active_tab ?? "") ?? doc.active_tab };
}

/** The object a schema-1 data, pivot or chart tab becomes; its place and size are the server's when it has one. */
function objectOf(tab: SheetTab, name: string, known: SheetObject | null): SheetObject {
  const id = tab.key;
  if (tab.kind === "pivot") return { type: "pivot", id, name, anchor: known?.anchor ?? { r: 0, c: 0 }, viz: tab.viz! };
  if (tab.kind === "chart") return { type: "chart", id, name, anchor: known?.anchor ?? { r: 1, c: 1 }, px: known?.type === "chart" ? known.px : { w: 640, h: 360 }, viz: tab.viz! };
  const { columns, order, sort, filters, calculated, frozen } = tab;
  const own = Object.fromEntries(Object.entries({ columns, order, sort, filters, calculated, frozen }).filter(([, v]) => v !== undefined));
  const table = known?.type === "table" ? known : null;
  const shown = (columns ?? []).filter(c => c.hidden !== true).length;
  return { type: "table", id, name, anchor: table?.anchor ?? { r: 0, c: 0 }, size: table?.size ?? { rows: 15, cols: Math.max(1, shown) }, fill_sheet: table?.fill_sheet ?? true, source: tab.source!, ...own };
}
