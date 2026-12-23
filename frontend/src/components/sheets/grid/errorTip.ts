import type { Cell } from "./source/CellSource";

/**
 * What the tooltip over an error cell says: the server's sentence (`m`), then where it happened, with the row number
 * written for the user's locale ("Division by zero: Cost is 0 in row 1,204"). The bare code is the fallback only.
 */
export function errorTipText(cell: Cell | undefined, row: number, locale?: string): string | null {
  if (cell === undefined || cell.t !== "e") return null;
  const sentence = typeof cell.m === "string" && cell.m.trim() !== "" ? cell.m.trim() : cell.v;
  return `${sentence} in row ${(row + 1).toLocaleString(locale)}`;
}
