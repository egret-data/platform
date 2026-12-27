import { NEEDS_TABLE_WHY } from "../extract/extractActions";
import type { ShellAction } from "../shell/menuModel";

export const MOVE_TABLE_LABEL = "Move or resize…";

/** Data > Move or resize table… */
export const moveTableAction: ShellAction = {
  id: "data.move-table",
  menu: "Data",
  label: "Move or resize table…",
  write: true,
  enabled: ctx => ctx.sheetGrid?.moveTable?.why() === null,
  why: ctx => (ctx.sheetGrid === null ? "Open a sheet to use this" : (ctx.sheetGrid.moveTable?.why() ?? NEEDS_TABLE_WHY)),
  run: ctx => ctx.sheetGrid?.moveTable?.open(),
};

/** What the Data menu can do about the place of a table; read when the menu opens. */
export interface MoveTableApi {
  /** Why it is off, or null. */
  why: () => string | null;
  open: () => void;
}
