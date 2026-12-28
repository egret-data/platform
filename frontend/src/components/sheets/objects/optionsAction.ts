import type { ShellAction } from "../shell/menuModel";

export const TABLE_OPTIONS_LABEL = "Table options…";
export const SELECT_TABLE_WHY = "Select a table first";

/** What Data > Table options… opens on the open sheet; `why` says why it cannot. */
export interface TableOptions {
  why: string | null;
  open: () => void;
}

/** Data > Table options…: a viewer may open it too, to read. Left out of a workbook without tables on its sheets (schema 1). */
export const tableOptionsAction: ShellAction = {
  id: "data.table-options",
  menu: "Data",
  label: TABLE_OPTIONS_LABEL,
  hidden: ctx => ctx.tableOptions == null,
  enabled: ctx => ctx.tableOptions?.why === null,
  why: ctx => ctx.tableOptions?.why ?? "",
  run: ctx => ctx.tableOptions?.open(),
};

/** The table the pane is about: the selected one, or the only one of the sheet. */
export function optionsTable(selected: string | null, onSheet: readonly { id: string }[]): { id: string; why: null } | { id: null; why: string } {
  if (selected !== null) return { id: selected, why: null };
  if (onSheet.length === 1) return { id: onSheet[0]!.id, why: null };
  return { id: null, why: onSheet.length === 0 ? "This sheet has no connected table" : SELECT_TABLE_WHY };
}
