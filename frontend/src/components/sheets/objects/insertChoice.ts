/** What Insert offers for a connected table on the open sheet: on it, or, when one table fills it, on a new one, with the reason. */
export function insertTableChoice(filledBy: { name: string } | null, tabLimitWhy: string | null): { label: string; note: string | null; why: string | null } {
  if (filledBy === null) return { label: "Connected table…", note: null, why: null };
  return { label: "Connected table on a new sheet…", note: `“${filledBy.name}” fills this sheet`, why: tabLimitWhy };
}
