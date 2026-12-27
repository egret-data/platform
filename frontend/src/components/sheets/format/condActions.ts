import type { ShellAction } from "../shell/menuModel";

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
