import type { CellRange, CellStyle } from "@/api/generated/model";
import type { SheetCopySource } from "../grid/clipboard/copySelection";
import { contains, intersects } from "./pivot/pivotPlaces";

const PLAIN: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };

/** The cells a table lies over, and its name. */
export interface Covered {
  name: string;
  range: CellRange;
}

export const crossedBy = (range: CellRange, tables: readonly Covered[]): Covered[] => tables.filter(t => intersects(range, t.range));

/** The sheet as a copy reads it: nothing under a table, which has cells of its own. */
export function withoutTables(source: SheetCopySource, tables: readonly Covered[]): SheetCopySource {
  if (tables.length === 0) return source;
  const under = (r: number, c: number) => tables.some(t => contains(t.range, r, c));
  return {
    peek: (r, c) => (under(r, c) ? { t: "null" } : source.peek(r, c)),
    input: (r, c) => (under(r, c) ? "" : source.input(r, c)),
    display: (r, c) => (under(r, c) ? "" : source.display(r, c)),
    style: (r, c) => (under(r, c) ? PLAIN : source.style(r, c)),
  };
}

export function notCopiedText(tables: readonly Covered[]): string | null {
  if (tables.length === 0) return null;
  const names = tables.map(t => `"${t.name}"`);
  if (names.length === 1) return `Table ${names[0]} was not copied. Select inside it to copy its rows.`;
  return `Tables ${names.slice(0, -1).join(", ")} and ${names.at(-1)} were not copied. Select inside one to copy its rows.`;
}
