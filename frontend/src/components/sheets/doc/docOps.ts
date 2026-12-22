import type {
  ColumnError,
  ColumnFormat,
  ColumnType,
  FilterSpec,
  SheetColumnMeta,
  SheetTab,
  SortDir,
  TabColumn,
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
