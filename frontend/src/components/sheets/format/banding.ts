import type { Banding } from "./condTypes";

/** The alternating colour of a cell: a header row has its own, and the rows after it count from the first. Undefined outside every range. */
export function bandFill(bandings: readonly Banding[], row: number, col: number): string | undefined {
  const band = bandings.find(({ range: r }) => row >= r.r0 && row <= r.r1 && col >= r.c0 && col <= r.c1);
  if (band === undefined) return undefined;
  const header = band.header ?? null;
  const at = row - band.range.r0 - (header === null ? 0 : 1);
  if (at < 0) return header ?? undefined;
  return at % 2 === 0 ? band.first : band.second;
}
