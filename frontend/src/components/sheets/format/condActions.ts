import { NARROW_WHY } from "../extract/extractActions";
import type { ShellAction, ShellContext } from "../shell/menuModel";

/** Format > Conditional formatting: opens the rules of the open sheet. A reader may read them too. */
export const condFormatAction: ShellAction = {
  // Not `format.…`: those give the grid the focus back.
  id: "panel.cond-format",
  menu: "Format",
  label: "Conditional formatting",
  enabled: ctx => ctx.sheetGrid !== null,
  why: () => "Open a sheet to use this",
  checked: ctx => ctx.panel === "cond",
  run: ctx => ctx.togglePanel("cond"),
};

function bandsOff(ctx: ShellContext): string | null {
  const grid = ctx.sheetGrid;
  if (grid?.alternating === undefined) return "Open a sheet to use this";
  if (grid.object?.type === "table") return `"${grid.object.name}" is a table: alternating colours are for cells. Select cells of the sheet first.`;
  if (grid.object != null) return `"${grid.object.name}" is selected. Select cells of the sheet first.`;
  return grid.alternating.narrow ? NARROW_WHY : null;
}

/** Format > Alternating colours…: opens the dialog for the selected cells. */
export const alternatingAction: ShellAction = {
  // Not `format.…`, for the same reason: the dialog has the focus.
  id: "dialog.alternating",
  menu: "Format",
  label: "Alternating colours…",
  write: true,
  enabled: ctx => bandsOff(ctx) === null,
  why: ctx => bandsOff(ctx) ?? "",
  run: ctx => ctx.sheetGrid?.alternating?.open(),
};
