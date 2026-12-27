import type { ImportFormats, ImportPreview, ImportResult, ImportWarning } from "@/api/generated/model";

/** Notices about formats: without them nothing of this is imported, so nothing of it can be lost. */
const FORMAT_CODES: ReadonlySet<string> = new Set(["formats_changed", "formats_dropped", "merges_dropped", "rules_dropped", "styles_unreadable"]);

const some = (n: number, one: string, many: string) => `${n.toLocaleString("en-US")} ${n === 1 ? one : many}`;
const splitText = (n: number) => `${some(n, "merged area is", "merged areas are")} split; ${n === 1 ? "it keeps its value" : "each keeps its value"} in the top-left cell.`;

/** The server's sentence, which has the count where it matters; the two that leave it out get it here. */
function textOf({ code, message, count }: ImportWarning): string {
  if (count === null) return message;
  if (code === "merged_cells") return splitText(count);
  if (code === "fake_leap_day") return `${some(count, "cell holds", "cells hold")} 1900-02-29, a day that does not exist, and ${count === 1 ? "shows" : "show"} #VALUE!.`;
  return message;
}

/** What the import changes, one line each. The server's list is for an import that keeps the formats; without them it is made here. */
export function importNotices({ warnings, formats }: Pick<ImportPreview, "warnings" | "formats">, keepFormats: boolean): string[] {
  const listed = warnings.filter(w => w.code !== "too_many_cells");
  if (keepFormats) return listed.map(textOf);
  const split = (formats?.merges ?? 0) + listed.reduce((n, w) => n + (w.code === "merges_dropped" ? (w.count ?? 0) : 0), 0);
  const values = listed.filter(w => !FORMAT_CODES.has(w.code));
  return [...values.map(textOf), ...(split > 0 && !values.some(w => w.code === "merged_cells") ? [splitText(split)] : [])];
}

/** What the import's final answer says and its preview did not: columns taken out or moved can cost more rules, which only the import counts. */
export function lateNotices(preview: Pick<ImportPreview, "warnings" | "formats">, result: Pick<ImportResult, "warnings">, keepFormats: boolean): string[] {
  const said = new Set(importNotices(preview, keepFormats));
  return importNotices({ warnings: result.warnings }, true).filter(text => !said.has(text));
}

/** What is kept, or null when the file has no formats that can be read. */
export function keptText(formats: ImportFormats | null | undefined): string | null {
  if (formats == null) return null;
  const parts = [
    formats.styled_cells > 0 && some(formats.styled_cells, "formatted cell", "formatted cells"),
    formats.merges > 0 && some(formats.merges, "merged area", "merged areas"),
    formats.rules > 0 && some(formats.rules, "conditional formatting rule", "conditional formatting rules"),
  ].filter((p): p is string => p !== false);
  return parts.length === 0 ? null : `${parts.join(", ")}.`;
}
