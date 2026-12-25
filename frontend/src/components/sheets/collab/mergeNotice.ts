import type { WorkbookDoc } from "@/api/generated/model";
import type { DocConflict } from "./mergeDoc";

/** What a person calls the tab field a conflict names. */
const FIELD_WORDS: Record<string, string> = {
  name: "name",
  kind: "type",
  source: "data source",
  calculated: "calculated columns",
  columns: "columns",
  order: "column order",
  frozen: "frozen rows and columns",
  sort: "sorting",
  filters: "filters",
  viz: "chart or pivot settings",
};

/**
 * The conflicts `mergeDoc` found, one plain sentence each, for the banner. Tab names only: no keys, no cell values.
 * `mine` is the document I kept, `result` what the merge made, so a tab is named by the document that has it.
 */
export function describeConflicts(conflicts: readonly DocConflict[], mine: WorkbookDoc, result: WorkbookDoc): string[] {
  const inResult = new Map((result.tabs ?? []).map(t => [t.key, t.name]));
  const inMine = new Map((mine.tabs ?? []).map(t => [t.key, t.name]));
  const lines: string[] = [];
  for (const c of conflicts) {
    if (c.tab === null) {
      lines.push("You and someone else both moved tabs. Their order is kept.");
      continue;
    }
    const kept = inResult.get(c.tab);
    const name = `“${kept ?? inMine.get(c.tab) ?? "a tab"}”`;
    if (c.field === "deleted") {
      lines.push(kept !== undefined ? `${name} was deleted by one of you and changed by the other. It is kept with the change.` : `${name} was deleted by someone else after you changed it. It stays deleted.`);
    } else if (c.field === "added") {
      lines.push(`You and someone else each added a tab at the same time. Both are kept: yours is ${name}.`);
    } else if (c.field === "name") {
      lines.push(`Your tab ${name} was renamed because that name was already taken.`);
    } else {
      lines.push(`You and someone else both changed the ${FIELD_WORDS[c.field] ?? "settings"} of ${name}. Their change is kept.`);
    }
  }
  return lines;
}
