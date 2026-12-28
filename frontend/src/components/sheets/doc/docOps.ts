import type {
  ColumnError,
  ColumnFormat,
  ColumnType,
  FilterSpec,
  SheetColumnMeta,
  SheetTab,
  SortDir,
  TabColumn,
  TabKind,
  WorkbookDoc,
} from "@/api/generated/model";

/** Stored width of a column the document has no entry for; the grid's own default column width. */
export const DEFAULT_COLUMN_WIDTH = 140;

/** One source column as the screen shows it: the document's choices laid over what the server reported. */
export interface ViewColumn {
  id: string;
  title: string;
  label: string | null;
  hidden: boolean;
  width: number;
  /** The document holds a width for this column (the user set it); otherwise `width` is only a type default. */
  widthStored: boolean;
  format: ColumnFormat | undefined;
  type: ColumnType;
  /** `true` the policy masks this column for the viewer, `false` it does not, `null` the server could not tell. */
  masked: boolean | null;
  /** Position in the source's own column order, which is the column index the window rows use. */
  index: number;
  /** A calculated column (S2): its cells come from a formula, not from the source. */
  calc: boolean;
  /** The formula of a calculated column; `null` for a source column. */
  formula: string | null;
  /** Why a calculated column cannot be computed (every cell is an error); `null` when it works. */
  error: ColumnError | null;
}

export function tabByKey(doc: WorkbookDoc, key: string): SheetTab | undefined {
  return doc.tabs?.find(t => t.key === key);
}

export function patchTab(doc: WorkbookDoc, key: string, edit: (tab: SheetTab) => SheetTab): WorkbookDoc {
  const tabs = doc.tabs ?? [];
  let changed = false;
  const next = tabs.map(tab => {
    if (tab.key !== key) return tab;
    const edited = edit(tab);
    if (edited !== tab) changed = true;
    return edited;
  });
  return changed ? { ...doc, tabs: next } : doc;
}

function defaultWidth(type: ColumnType): number {
  switch (type) {
    case "n":
      return 110;
    case "b":
      return 80;
    case "d":
      return 110;
    case "ts":
      return 170;
    default:
      return DEFAULT_COLUMN_WIDTH;
  }
}

/** Every source column, in display order: `order` first, then the ones it does not name, in source order. */
export function viewColumns(tab: SheetTab, meta: readonly SheetColumnMeta[]): ViewColumn[] {
  const byId = new Map(meta.map((m, index) => [m.id, { m, index }] as const));
  const seen = new Set<string>();
  const ids: string[] = [];
  for (const id of tab.order ?? []) {
    if (byId.has(id) && !seen.has(id)) {
      seen.add(id);
      ids.push(id);
    }
  }
  for (const m of meta) if (!seen.has(m.id)) ids.push(m.id);
  const stored = new Map((tab.columns ?? []).map(c => [c.id, c] as const));
  return ids.map(id => {
    const { m, index } = byId.get(id)!;
    const c = stored.get(id);
    return {
      id,
      title: m.title,
      label: c?.label ?? null,
      hidden: c?.hidden === true,
      width: c?.width !== undefined && c.width > 0 ? c.width : defaultWidth(m.type),
      widthStored: c?.width !== undefined && c.width > 0,
      format: c?.format,
      type: m.type,
      masked: m.masked,
      index,
      calc: m.calc === true,
      formula: m.formula ?? null,
      error: m.error ?? null,
    };
  });
}

/** The text a column header shows: the label the user chose, else the source's title. */
export function columnTitle(column: Pick<ViewColumn, "label" | "title">): string {
  return column.label !== null && column.label.trim() !== "" ? column.label : column.title;
}

/** The tab removed and, when it was the active one, the neighbour made active; the last tab is never removed. */
export function removeTab(doc: WorkbookDoc, key: string): WorkbookDoc {
  const tabs = doc.tabs ?? [];
  const at = tabs.findIndex(t => t.key === key);
  if (at < 0 || tabs.length <= 1) return doc;
  const rest = tabs.filter(t => t.key !== key);
  const active = doc.active_tab === key || doc.active_tab === undefined ? (rest[Math.min(at, rest.length - 1)]?.key ?? rest[0]!.key) : doc.active_tab;
  return { ...doc, tabs: rest, active_tab: active };
}

export function setColumnProp(tab: SheetTab, id: string, patch: Partial<Omit<TabColumn, "id">>): SheetTab {
  const columns = tab.columns ?? [];
  const at = columns.findIndex(c => c.id === id);
  const current: TabColumn = at >= 0 ? columns[at]! : { id, width: 0 };
  const next: TabColumn = { ...current, ...patch };
  if (at < 0) return { ...tab, columns: [...columns, { ...next, width: next.width || DEFAULT_COLUMN_WIDTH }] };
  return { ...tab, columns: columns.map((c, i) => (i === at ? next : c)) };
}

/** Moves `id` to display position `toIndex` among all the source's columns and records the whole order. */
export function moveColumn(tab: SheetTab, meta: readonly SheetColumnMeta[], id: string, toIndex: number): SheetTab {
  const ids = viewColumns(tab, meta).map(c => c.id);
  const from = ids.indexOf(id);
  if (from < 0) return tab;
  ids.splice(from, 1);
  ids.splice(Math.max(0, Math.min(ids.length, toIndex)), 0, id);
  return { ...tab, order: ids };
}

export function setFrozen(tab: SheetTab, columns: number): SheetTab {
  return { ...tab, frozen: { columns: Math.max(0, Math.floor(columns)) } };
}

/** One sort column at a time; `null` clears it. */
export function setSort(tab: SheetTab, column: string, dir: SortDir | null): SheetTab {
  return { ...tab, sort: dir === null ? [] : [{ column, dir }] };
}

/** One filter per column: a new one replaces the old on that column. */
export function addFilter(tab: SheetTab, filter: FilterSpec): SheetTab {
  const rest = (tab.filters ?? []).filter(f => f.column !== filter.column);
  return { ...tab, filters: [...rest, filter].sort((a, b) => a.column.localeCompare(b.column)) };
}

export function removeFilter(tab: SheetTab, column: string): SheetTab {
  return { ...tab, filters: (tab.filters ?? []).filter(f => f.column !== column) };
}

/**
 * What the server reads the rows from: sort, filters and calculated columns of the *saved* tab. A different key
 * means a different session is needed, so the grid reopens; widths, labels and hidden columns do not change it.
 */
export function sortFilterKey(tab: SheetTab | undefined): string {
  const calculated = tab?.calculated ?? [];
  return JSON.stringify(calculated.length === 0 ? [tab?.sort ?? [], tab?.filters ?? []] : [tab?.sort ?? [], tab?.filters ?? [], calculated]);
}

// ---- Tabs: names, kinds, add / duplicate / move (spec §4.1, §5, §7.2) ----

/** Spec §7.2: a data tab (reads a source), a sheet tab (cells of its own), or a pivot or chart tab (S3 §5). */
export type TabKindName = TabKind;

/** The longest tab name, in letters as a person sees them (spec §4.1). */
export const MAX_TAB_NAME = 31;
const FORBIDDEN_TAB_CHARS = /[[\]:*?/\\]/;

/** Letters as a person sees them: a composed Vietnamese "ệ" and its decomposed form both count once. */
function letters(name: string): number {
  return [...name.normalize("NFC")].length;
}

/** Tab names are unique without regard to case (spec §4.1). */
function sameName(a: string, b: string): boolean {
  return a.normalize("NFC").toLowerCase() === b.normalize("NFC").toLowerCase();
}

/** The tab's kind; `"data"` when it names none or an unknown one (S1 documents have only data tabs). */
export function tabKind(tab: { kind?: string }): TabKindName {
  return tab.kind === "sheet" || tab.kind === "pivot" || tab.kind === "chart" ? tab.kind : "data";
}

/**
 * Why `name` cannot be a tab's name, in plain words, or `null` when it can. `selfKey` is the tab being renamed: it
 * may keep its own name in another case.
 */
export function validateTabName(name: string, tabs: readonly { key: string; name: string }[], selfKey: string | null, noun: "tab" | "table" = "tab"): string | null {
  const trimmed = name.trim();
  if (trimmed === "") return `Type a name for the ${noun}.`;
  if (letters(trimmed) > MAX_TAB_NAME) return `A ${noun} name can be at most ${MAX_TAB_NAME} characters.`;
  if (FORBIDDEN_TAB_CHARS.test(trimmed)) return `A ${noun} name can't contain any of these characters: [ ] : * ? / \\`;
  if (trimmed.startsWith("__")) return `A ${noun} name can't start with two underscores (__).`;
  if (trimmed.startsWith("'") || trimmed.endsWith("'")) return `A ${noun} name can't start or end with an apostrophe (').`;
  const other = tabs.find(t => t.key !== selfKey && sameName(t.name, trimmed));
  if (other !== undefined) return `Another tab${noun === "table" ? " or table" : ""} is already called “${other.name}”. Choose a different name.`;
  return null;
}

/** `base` when no tab has it, else `base (2)`, `base (3)`, …, with `base` shortened so the result fits 31 letters. */
export function uniqueTabName(base: string, tabs: readonly { name: string }[]): string {
  const taken = (name: string) => tabs.some(t => sameName(t.name, name));
  const fit = (text: string, room: number) => [...text.normalize("NFC")].slice(0, room).join("");
  const trimmed = fit(base.trim(), MAX_TAB_NAME);
  if (!taken(trimmed)) return trimmed;
  for (let n = 2; ; n++) {
    const suffix = ` (${n})`;
    const name = `${fit(trimmed, MAX_TAB_NAME - suffix.length).trimEnd()}${suffix}`;
    if (!taken(name)) return name;
  }
}

/**
 * A name the user did not type (a table's or dataset's name) made into a valid tab name: forbidden characters become
 * spaces, leading underscores go, an empty result is "Data", and `uniqueTabName` makes it free and short enough.
 */
export function defaultTabName(base: string, tabs: readonly { name: string }[]): string {
  const cleaned = base.replace(new RegExp(FORBIDDEN_TAB_CHARS.source, "g"), " ").replace(/\s+/g, " ").trim().replace(/^[_'\s]+/, "").replace(/[\s']+$/, "").trim();
  return uniqueTabName(cleaned === "" ? "Data" : cleaned, tabs);
}

/** Every tab key and object id: they share one name space, because a route takes either as its `{tab}`. */
export function takenIds(doc: WorkbookDoc): Set<string> {
  return new Set((doc.tabs ?? []).flatMap(t => [t.key, ...(t.objects ?? []).map(o => o.id)]));
}

/** Every name a formula can put before `!` or `[`: the sheets' and the connected tables'. */
export function takenNames(doc: WorkbookDoc): { name: string }[] {
  return (doc.tabs ?? []).flatMap(t => [t, ...(t.objects ?? []).filter(o => o.type === "table")]);
}

/** A key no tab and no object of the document uses, `[a-z0-9]{1,16}`. */
export function newTabKey(doc: WorkbookDoc): string {
  const used = takenIds(doc);
  for (let n = (doc.tabs?.length ?? 0) + 1; ; n++) {
    const key = `t${n}`;
    if (!used.has(key)) return key;
  }
}

/** An empty sheet tab named after the first free `SheetN`. */
/** A new sheet tab as the client sends it: no `source`, no `content` (the server gives it the empty-content hash on save, spec §5). */
export function newSheetTab(doc: WorkbookDoc): SheetTab {
  const names = takenNames(doc);
  let n = 1;
  while (names.some(t => sameName(t.name, `Sheet${n}`))) n++;
  return { key: newTabKey(doc), name: `Sheet${n}`, kind: "sheet" };
}

/** `tab` appended to the document and made the active tab. */
export function addTab(doc: WorkbookDoc, tab: SheetTab): WorkbookDoc {
  return { ...doc, tabs: [...(doc.tabs ?? []), tab], active_tab: tab.key };
}

/**
 * A copy of the tab right after it, under a unique name and a new key, made active. A sheet tab's copy keeps the source
 * tab's `content` ref: the server keeps it when that content is stored for this workbook (B6), so the two share content
 * until one is edited. `content` overrides the copied ref (the client's own may be stale after cell ops). No existing tab's `content` is touched.
 */
export function duplicateTab(doc: WorkbookDoc, key: string, content?: string | null): WorkbookDoc {
  const tabs = doc.tabs ?? [];
  const at = tabs.findIndex(t => t.key === key);
  if (at < 0) return doc;
  const copy: SheetTab = { ...structuredClone(tabs[at]!), key: newTabKey(doc), name: uniqueTabName(tabs[at]!.name, tabs) };
  // The copy takes `content` (the source tab's latest ref, read after its cell ops) when given; the source tab is not touched.
  if (content !== undefined && content !== null) copy.content = content;
  if (copy.objects !== undefined) {
    // Ids and table names are the workbook's, not the sheet's; the table that is its whole sheet keeps the sheet's name.
    const ids = takenIds({ ...doc, tabs: [...tabs, { ...copy, objects: [] }] });
    const names = [...takenNames(doc), copy];
    const fresh = () => {
      let n = 1;
      while (ids.has(`o${n}`)) n++;
      ids.add(`o${n}`);
      return `o${n}`;
    };
    copy.objects = copy.objects.map(o => {
      // A chart over the sheet's own cells reads the copy's, as the formulas on the copy do.
      if (o.type === "chart" && "range" in o.viz.source && o.viz.source.range.tab === key) {
        return { ...o, id: fresh(), viz: { ...o.viz, source: { range: { ...o.viz.source.range, tab: copy.key } } } };
      }
      if (o.type !== "table") return { ...o, id: fresh() };
      const name = o.fill_sheet === true ? copy.name : uniqueTabName(o.name, names);
      names.push({ ...copy, name });
      return { ...o, id: fresh(), name };
    });
  }
  return { ...doc, tabs: [...tabs.slice(0, at + 1), copy, ...tabs.slice(at + 1)], active_tab: copy.key };
}

/** The tab moved to position `toIndex` (clamped); the same document when nothing moves. */
export function moveTab(doc: WorkbookDoc, key: string, toIndex: number): WorkbookDoc {
  const tabs = [...(doc.tabs ?? [])];
  const from = tabs.findIndex(t => t.key === key);
  const to = Math.max(0, Math.min(tabs.length - 1, Math.floor(toIndex)));
  if (from < 0 || from === to) return doc;
  const [moved] = tabs.splice(from, 1);
  tabs.splice(to, 0, moved!);
  return { ...doc, tabs };
}

// ---- Pivot and chart tabs (S3 §5, §9) ----

/** What a viz reads: a data tab or a table (by its id), a pivot, or the sheet of a range; nothing once the cells of its range are gone. */
function vizSourceKey(viz: SheetTab["viz"]): string | null {
  const source = viz?.source;
  if (source === undefined) return null;
  if ("tab" in source) return source.tab;
  if ("pivot" in source) return source.pivot;
  return source.range.gone === true ? null : source.range.tab;
}

/**
 * The data tab(s) a pivot or chart reads, through a pivot when it charts one; none for any other tab. A range chart reads a
 * sheet tab, not a data tab, so it names none; `sessionTabsOf` names that sheet tab. Used to open again only what the open pane needs.
 */
export function dataTabsOf(doc: WorkbookDoc, key: string): string[] {
  const tabs = doc.tabs ?? [];
  const seen = new Set<string>();
  let tab = tabs.find(t => t.key === key);
  if (tab === undefined || (tab.kind !== "pivot" && tab.kind !== "chart")) return [];
  while (tab !== undefined && !seen.has(tab.key)) {
    seen.add(tab.key);
    const source: NonNullable<SheetTab["viz"]>["source"] | undefined = tab.viz?.source;
    if (source === undefined || "range" in source) return [];
    if ("tab" in source) return [source.tab];
    const pivotKey: string = source.pivot;
    tab = tabs.find(t => t.key === pivotKey);
  }
  return [];
}

/**
 * The tab(s) whose shared session the open pivot or chart holds: `dataTabsOf`, and for a range chart the sheet tab it reads.
 * Opening these again gives the pane a new session, so it runs again.
 */
export function sessionTabsOf(doc: WorkbookDoc, key: string): string[] {
  const tab = (doc.tabs ?? []).find(t => t.key === key);
  const source = tab?.kind === "chart" ? tab.viz?.source : undefined;
  return source !== undefined && "range" in source ? [source.range.tab] : dataTabsOf(doc, key);
}

/** A tab or an object of the workbook, as the delete dialog names it. */
export interface Named {
  key: string;
  name: string;
  kind: TabKindName;
  /** It is a tab, not an object on a sheet. */
  tab: boolean;
}

/** The pivots and charts of the workbook: tabs of their own (schema 1), or objects on a sheet (schema 2). */
function vizNodes(doc: WorkbookDoc): (Named & { host: string | null; reads: string | null })[] {
  return (doc.tabs ?? []).flatMap(tab => [
    ...(tab.kind === "pivot" || tab.kind === "chart" ? [{ key: tab.key, name: tab.name, kind: tab.kind, tab: true, host: null, reads: vizSourceKey(tab.viz) }] : []),
    ...(tab.objects ?? []).flatMap(o => (o.type === "table" ? [] : [{ key: o.id, name: o.name, kind: o.type, tab: false, host: tab.key, reads: vizSourceKey(o.viz) }])),
  ]);
}

/**
 * Every pivot and chart that reads the tab `key` or a table on it, directly or through a pivot, in tab order: deleting the tab deletes
 * them. What stands on that very sheet goes with it anyway and is not named.
 */
export function dependentsOf(doc: WorkbookDoc, key: string): Named[] {
  return readersOf(doc, [key, ...(tabByKey(doc, key)?.objects ?? []).map(o => o.id)], key).map(({ host: _host, ...node }) => node);
}

/** Every pivot and chart that reads the table or pivot `id`, directly or through a pivot, with the sheet it stands on. */
export function objectReaders(doc: WorkbookDoc, id: string): (Named & { host: string | null })[] {
  return readersOf(doc, [id], null);
}

function readersOf(doc: WorkbookDoc, keys: readonly string[], leaving: string | null): (Named & { host: string | null })[] {
  const gone = new Set(keys);
  const others = vizNodes(doc).filter(n => !gone.has(n.key) && (leaving === null || n.host !== leaving));
  // A chart on a pivot may come before the pivot: repeat until no more join.
  for (let grew = true; grew; ) {
    grew = false;
    for (const node of others) {
      if (!gone.has(node.key) && node.reads !== null && gone.has(node.reads)) {
        gone.add(node.key);
        grew = true;
      }
    }
  }
  return others.filter(n => gone.has(n.key)).map(({ reads: _reads, ...node }) => node);
}

/** All that goes when the tab `key` is deleted: the tab, the pivots and charts on it, and those that read it. */
export function leavingWith(doc: WorkbookDoc, key: string): Named[] {
  const tab = tabByKey(doc, key);
  if (tab === undefined) return [];
  return [{ key, name: tab.name, kind: tabKind(tab), tab: true }, ...vizNodes(doc).filter(n => n.host === key).map(({ host: _host, reads: _reads, ...node }) => node), ...dependentsOf(doc, key)];
}

/**
 * The tab and what reads it removed in one document change (one undo step); the active tab moves to the nearest survivor when it
 * went. A sheet that loses an object stays. The same document when the tab is unknown or the change would leave no tab.
 */
export function removeTabWithDependents(doc: WorkbookDoc, key: string): WorkbookDoc {
  const tabs = doc.tabs ?? [];
  const at = tabs.findIndex(t => t.key === key);
  if (at < 0) return doc;
  const gone = new Set([key, ...dependentsOf(doc, key).map(t => t.key)]);
  const rest = tabs
    .filter(t => !gone.has(t.key))
    .map(t => (t.objects?.some(o => gone.has(o.id)) === true ? { ...t, objects: t.objects.filter(o => !gone.has(o.id)) } : t));
  if (rest.length === 0) return doc;
  const keepActive = doc.active_tab !== undefined && !gone.has(doc.active_tab);
  const nearest = tabs.slice(at).find(t => !gone.has(t.key)) ?? rest.at(-1)!;
  return { ...doc, tabs: rest, active_tab: keepActive ? doc.active_tab : nearest.key };
}

/** The tab under a new name, and with it the table that fills it: formulas name the table (`Orders[Amount]`), as they named the data tab. */
export function renameTab(doc: WorkbookDoc, key: string, name: string): WorkbookDoc {
  return patchTab(doc, key, tab => ({ ...tab, name, ...(tab.objects === undefined ? {} : { objects: tab.objects.map(o => (o.type === "table" && o.fill_sheet === true ? { ...o, name } : o)) }) }));
}

/**
 * What a drill-through returned (the server leaves its key and ids to us), appended under a free key and name and made active: a data
 * tab, or at schema 2 a sheet that one table fills.
 */
export function addDrillTab(doc: WorkbookDoc, tab: SheetTab): WorkbookDoc {
  const tabs = doc.tabs ?? [];
  const filling = tab.objects?.find(o => o.type === "table");
  if (doc.schema === 2 && filling !== undefined) {
    const key = newTabKey(doc);
    const used = takenIds(doc).add(key);
    let n = 1;
    while (used.has(`o${n}`)) n++;
    const name = uniqueTabName(tab.name, takenNames(doc));
    return addTab(doc, { key, name, kind: "sheet", objects: [{ ...filling, id: `o${n}`, name, anchor: { r: 0, c: 0 }, fill_sheet: true }] });
  }
  return addTab(doc, { ...tab, key: newTabKey(doc), name: uniqueTabName(tab.name, tabs), kind: "data" });
}
