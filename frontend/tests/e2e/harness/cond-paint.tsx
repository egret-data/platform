// E2E-only page (served by the Vite dev server, never built): F1's layers drawn with the sheet's own painter on a bare canvas, cell
// backgrounds first and `paintOverlay` after, as the grid does. Query: `theme=dark`.
import { bandFill } from "@/components/sheets/format/banding";
import { withFormats } from "@/components/sheets/format/condPaint";
import type { CondStyle } from "@/components/sheets/format/condTypes";
import { canvasMeasure, cellTheme, contrastRatio, gridOf, paintOverlay } from "@/components/sheets/grid/sheet/cellPaint";
import type { CellStyle } from "@/components/sheets/grid/sheet/types";

const dark = new URLSearchParams(location.search).get("theme") === "dark";
const [bg, ink] = dark ? ["#0a0a0a", "#f5f5f5"] : ["#ffffff", "#0f1729"];
const W = 100;
const H = 30;
const plain: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };
const own: Record<string, CellStyle> = { "2:1": { ...plain, fill: "#00ff00" }, "3:1": { ...plain, fill: "#00ff00" } };
const rules: Record<string, CondStyle> = { "3:1": { fill: "#1d4ed8" }, "2:2": { fill: "#fde2e1" }, "4:0": { fill: "#7f1d1d" }, "5:1": { fill: "#ffff00" } };
const merge = { r0: 4, c0: 0, r1: 5, c1: 1 };
const bands = [{ id: "b", range: { r0: 0, c0: 0, r1: 5, c1: 2 }, header: "#334155", first: "#dbeafe", second: "#93c5fd" }];

const base = gridOf({ rowCount: () => 6, colCount: () => 4, style: (r, c) => own[`${r}:${c}`] ?? plain, display: (r, c) => (r > 4 || (r === 4 && c === 1) ? "" : "MMMM"), peek: () => ({ t: "s" }), size: axis => (axis === "col" ? W : H), mergeAt: (r, c) => (r >= 4 && c <= 1 ? merge : undefined) });
const grid = withFormats(base, { band: (r, c) => bandFill(bands, r, c), cond: (r, c) => rules[`${r}:${c}`] }, ink);

const canvas = document.createElement("canvas");
Object.assign(canvas, { width: 4 * W, height: 6 * H, id: "paint" });
document.body.append(canvas);
const ctx = canvas.getContext("2d")!;
const cells = Array.from({ length: 24 }, (_, i) => ({ row: Math.floor(i / 4), col: i % 4, rect: { x: (i % 4) * W, y: Math.floor(i / 4) * H, width: W, height: H } }));
for (const { row, col, rect } of cells) {
  ctx.fillStyle = cellTheme(grid.style(row, col), { baseFontStyle: "13px", fontFamily: "sans-serif", textDark: ink }, false).bgCell ?? bg;
  ctx.fillRect(rect.x, rect.y, W, H);
}
paintOverlay(ctx, grid, cells, canvasMeasure({ baseFontPx: 13, fontFamily: "sans-serif", fallback: t => t.length * 8 }), { bg, text: ink });
(window as unknown as { contrastRatio: typeof contrastRatio }).contrastRatio = contrastRatio;
canvas.dataset.painted = "yes";
