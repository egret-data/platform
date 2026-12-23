import type { CalcColumn, SheetColumnMeta, SheetTab } from "@/api/generated/model";

import { viewColumns } from "../doc/docOps";

/** The contract's limit per data tab (`calculated` ≤ 50, `sheets.max_calc_columns`). */
export const MAX_CALC_COLUMNS = 50;

/** `c_` + up to 30 of `[a-z0-9_]`, as the document validator requires. */
const ID_BODY_MAX = 30;

export function canAddCalc(tab: SheetTab): boolean {
  return (tab.calculated ?? []).length < MAX_CALC_COLUMNS;
}

function slug(name: string): string {
  const base = name
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/đ/gi, "d")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .slice(0, ID_BODY_MAX)
    .replace(/_+$/g, "");
  return base === "" ? "calc" : base;
}

/** A fresh id for `name`, unique among `taken` (the ids already in use by source and calculated columns). */
export function calcIdFor(name: string, taken: ReadonlySet<string>): string {
  const base = slug(name);
  let id = `c_${base}`;
  for (let n = 2; taken.has(id); n += 1) {
    const suffix = `_${n}`;
    id = `c_${base.slice(0, ID_BODY_MAX - suffix.length)}${suffix}`;
  }
  return id;
}

/** Why `name` cannot be a calculated column's name, or `null`. `exceptId` is the column being renamed. */
export function calcNameError(name: string, tab: SheetTab, meta: readonly SheetColumnMeta[], exceptId?: string): string | null {
  const trimmed = name.trim();
  if (trimmed === "") return "Enter a name for the column.";
  const key = trimmed.toLowerCase();
  const clash =
    meta.some(m => m.id !== exceptId && m.title.trim().toLowerCase() === key) ||
    (tab.calculated ?? []).some(c => c.id !== exceptId && c.name.trim().toLowerCase() === key);
  return clash ? `A column named “${trimmed}” already exists.` : null;
}

function takenIds(tab: SheetTab, meta: readonly SheetColumnMeta[]): Set<string> {
  return new Set([...meta.map(m => m.id), ...(tab.calculated ?? []).map(c => c.id), ...(tab.order ?? [])]);
}

/**
 * Adds a calculated column and places it right after `afterId` (the column the menu was opened on), or last. The whole
 * display order is written, because an absent `order` means "source order" and would drop the new column to the end.
 * `null` when the name is not allowed or the tab already has the most calculated columns.
 */
export function addCalcColumn(
  tab: SheetTab,
  meta: readonly SheetColumnMeta[],
  input: { name: string; formula: string },
  afterId: string | null,
): { tab: SheetTab; id: string } | null {
  if (!canAddCalc(tab) || calcNameError(input.name, tab, meta) !== null) return null;
  const id = calcIdFor(input.name, takenIds(tab, meta));
  const ids = viewColumns(tab, meta).map(c => c.id);
  // Calculated columns the server has not reported yet (no session since they were added) stay where `order` put them.
  for (const known of tab.order ?? []) if (!ids.includes(known)) ids.push(known);
  const at = afterId === null ? -1 : ids.indexOf(afterId);
  ids.splice(at < 0 ? ids.length : at + 1, 0, id);
  const added: CalcColumn = { id, name: input.name.trim(), formula: input.formula };
  return { tab: { ...tab, calculated: [...(tab.calculated ?? []), added], order: ids }, id };
}

function patchCalc(tab: SheetTab, id: string, edit: (c: CalcColumn) => CalcColumn): SheetTab {
  const list = tab.calculated ?? [];
  const at = list.findIndex(c => c.id === id);
  if (at < 0) return tab;
  const next = edit(list[at]!);
  if (next === list[at]) return tab;
  return { ...tab, calculated: list.map((c, i) => (i === at ? next : c)) };
}

export function setCalcFormula(tab: SheetTab, id: string, formula: string): SheetTab {
  return patchCalc(tab, id, c => (c.formula === formula ? c : { ...c, formula }));
}

/** Only the name changes: the server rewrites every formula that refers to the old name when it saves. */
export function renameCalcColumn(tab: SheetTab, id: string, name: string): SheetTab {
  return patchCalc(tab, id, c => (c.name === name.trim() ? c : { ...c, name: name.trim() }));
}

/** Removes the column and everything in the tab that points at it, so the saved document stays valid. */
export function deleteCalcColumn(tab: SheetTab, id: string): SheetTab {
  if (!(tab.calculated ?? []).some(c => c.id === id)) return tab;
  return {
    ...tab,
    calculated: (tab.calculated ?? []).filter(c => c.id !== id),
    ...(tab.order === undefined ? {} : { order: tab.order.filter(o => o !== id) }),
    ...(tab.columns === undefined ? {} : { columns: tab.columns.filter(c => c.id !== id) }),
    ...(tab.sort === undefined ? {} : { sort: tab.sort.filter(s => s.column !== id) }),
    ...(tab.filters === undefined ? {} : { filters: tab.filters.filter(f => f.column !== id) }),
  };
}

/** Where a 400's `details.field` points in a calculated column: `tabs[i].calculated[j].id|name|formula`. */
export interface CalcFieldTarget {
  tab: string;
  columnId: string;
  part: "id" | "name" | "formula";
}

export function calcFieldTarget(field: string | null | undefined, doc: { tabs?: readonly SheetTab[] }): CalcFieldTarget | null {
  const match = field === null || field === undefined ? null : /^tabs\[(\d+)\]\.calculated\[(\d+)\]\.(id|name|formula)$/.exec(field);
  if (match === null) return null;
  const tab = doc.tabs?.[Number(match[1])];
  const column = tab?.calculated?.[Number(match[2])];
  if (tab === undefined || column === undefined) return null;
  return { tab: tab.key, columnId: column.id, part: match[3] as CalcFieldTarget["part"] };
}

/**
 * The calculated column a refused save blames, for the "Not saved" row. The path is read against the document that was SENT (its
 * indexes mean something there only) and kept as a column id; the row goes away once that column was removed or its name or
 * formula changed, because the sentence no longer describes it.
 */
export function resolveCalcRejection(
  rejection: { field: string | null; message: string; sent: { doc: { tabs?: readonly SheetTab[] } } } | null,
  current: { doc: { tabs?: readonly SheetTab[] } },
): { columnId: string; part: CalcFieldTarget["part"]; message: string } | null {
  if (rejection === null) return null;
  const target = calcFieldTarget(rejection.field, rejection.sent.doc);
  if (target === null) return null;
  const find = (doc: { tabs?: readonly SheetTab[] }) => doc.tabs?.find(t => t.key === target.tab)?.calculated?.find(c => c.id === target.columnId);
  const before = find(rejection.sent.doc);
  const now = find(current.doc);
  if (before === undefined || now === undefined || now.name !== before.name || now.formula !== before.formula) return null;
  return { columnId: target.columnId, part: target.part, message: rejection.message };
}
