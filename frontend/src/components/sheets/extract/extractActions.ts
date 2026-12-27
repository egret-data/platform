import type { ExtractMode } from "@/api/generated/model";
import type { ShellAction, ShellContext } from "../shell/menuModel";
import { EXTRACT_FORBIDDEN_WHY } from "./extractErrors";

export const NEEDS_TABLE_WHY = "This sheet has no connected table";
export const NEEDS_LINK_WHY = "Select a cell in a block you extracted with a link";
export const NARROW_WHY = "Open this workbook on a wider screen to do this";
const NEEDS_SHEET_WHY = "Open a sheet to use this";

export const EXTRACT_LABEL: Record<ExtractMode, string> = { extract: "Extract to cells…", update: "Update extract…", explode: "Explode table…" };

/** Why the action is off, or null. A missing right comes first: nothing on the sheet would change it. */
function whyOff(mode: ExtractMode, ctx: ShellContext): string | null {
  if (!ctx.canExport) return EXTRACT_FORBIDDEN_WHY;
  const extract = ctx.sheetGrid?.extract;
  if (extract === undefined) return NEEDS_SHEET_WHY;
  if (extract.narrow) return NARROW_WHY;
  if (mode === "update") return extract.onLink() ? null : NEEDS_LINK_WHY;
  return extract.hasTable() ? null : NEEDS_TABLE_WHY;
}

/** Data > Extract to cells…, Update extract…, Explode table… */
export function extractActions(): ShellAction[] {
  return (["extract", "update", "explode"] as const).map(mode => ({
    id: `data.${mode}`,
    menu: "Data" as const,
    label: EXTRACT_LABEL[mode],
    write: true,
    enabled: ctx => whyOff(mode, ctx) === null,
    why: ctx => whyOff(mode, ctx) ?? "",
    run: ctx => ctx.sheetGrid?.extract?.open(mode),
    ...(mode === "extract" ? { separatorBefore: true } : {}),
  }));
}
