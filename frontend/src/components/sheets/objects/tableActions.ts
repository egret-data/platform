import type { SheetColumnMeta, SheetTab } from "@/api/generated/model";
import { calcNameError, deleteCalcColumn, renameCalcColumn } from "../calc/calcOps";
import type { ColumnActions } from "../ColumnsPanel";
import { addFilter, moveColumn, setColumnProp, setFrozen, setSort, viewColumns } from "../doc/docOps";
import { FORMAT_CHOICES } from "../doc/formatCell";
import { editTable, tableTab, type TableObject } from "../doc/objects";

export interface TableActionsOptions {
  /** The columns the source has for this viewer. */
  meta: readonly SheetColumnMeta[];
  /** The table as it is on screen, for a check that must answer at once. */
  table: TableObject;
  /** One change, made on the newest table when its turn comes: nothing here may carry over what the screen showed. */
  change: (fn: (table: TableObject) => TableObject) => void;
}

/** What a column's menu does to a connected table: each action is one `object_update`. Adding a calculated column is not offered here. */
export function tableActions({ meta, table, change }: TableActionsOptions): ColumnActions {
  const on = (fn: (tab: SheetTab) => SheetTab) => change(t => editTable(t, fn));
  return {
    hide: (id, hidden) => on(t => setColumnProp(t, id, { hidden })),
    sort: (id, dir) => on(t => setSort(t, id, dir)),
    label: (id, label) => on(t => setColumnProp(t, id, { label })),
    freezeUpTo: id =>
      on(t => {
        const shown = viewColumns(t, meta).filter(c => !c.hidden);
        return setFrozen(t, shown.findIndex(c => c.id === id) + 1);
      }),
    move: (id, delta) =>
      on(t => {
        const at = viewColumns(t, meta).findIndex(c => c.id === id);
        return at < 0 ? t : moveColumn(t, meta, id, at + delta);
      }),
    format: (id, choice) => {
      const picked = FORMAT_CHOICES[choice];
      if (picked !== undefined) on(t => setColumnProp(t, id, { format: picked.format }));
    },
    filter: filter => on(t => addFilter(t, filter)),
    renameCalc: (id, name) => {
      const problem = calcNameError(name, tableTab(table), meta, id);
      if (problem === null) on(t => renameCalcColumn(t, id, name));
      return problem;
    },
    deleteCalc: id => on(t => deleteCalcColumn(t, id)),
  };
}
