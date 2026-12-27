import type { CellStyle } from "../grid/sheet/types";
import { textOnFill, type PaintGrid } from "../grid/sheet/cellPaint";
import type { CondStyle } from "./condTypes";

/** What is painted over a cell's own format, by address. */
export interface FormatLayers {
  band(row: number, col: number): string | undefined;
  cond(row: number, col: number): CondStyle | undefined;
}

/**
 * One cell's look, weakest first: alternating colour, the cell's own format, the rules. Text without a colour of its own on a
 * colour that is not the cell's own takes the ink that reads on it, an error's red included.
 */
export function layerStyle(own: CellStyle, band: string | undefined, cond: CondStyle | undefined, themeText?: string): CellStyle {
  if (band === undefined && cond === undefined) return own;
  const over = cond?.fill ?? (own.fill == null ? band : undefined);
  const color = cond?.color ?? own.color ?? (over === undefined ? null : textOnFill(over, themeText));
  return {
    ...own,
    b: cond?.b ?? own.b,
    i: cond?.i ?? own.i,
    u: cond?.u ?? own.u,
    ...(cond?.strike == null ? {} : { strike: cond.strike }),
    ...(over === undefined ? {} : { fill: over }),
    ...(color === null ? {} : { color }),
  };
}

/** The painter's grid with the layers in every style it reads. A merged area looks like its top-left cell, whichever cell is asked. */
export function withFormats(grid: PaintGrid, layers: FormatLayers, themeText?: string): PaintGrid {
  const out = Object.create(grid) as PaintGrid;
  out.style = (row, col) => {
    const merge = grid.mergeAt(row, col);
    const r = merge?.r0 ?? row;
    const c = merge?.c0 ?? col;
    return layerStyle(grid.style(row, col), layers.band(r, c), layers.cond(r, c), themeText);
  };
  return out;
}
