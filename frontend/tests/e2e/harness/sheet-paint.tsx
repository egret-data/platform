// E2E-only page (served by the Vite dev server, never built): one sheet tab grid with a merge, a bordered range and a
// struck-through cell, to prove the canvas overlay (`drawCell.afterGrid`) paints in a real browser through DataEditor.
import { useMemo, useState } from "react";
import ReactDOM from "react-dom/client";
import "@/index.css";
import { FUNCTIONS } from "@/components/sheets/formula/fixtures";
import { SheetCellSource } from "@/components/sheets/grid/sheet/SheetCellSource";
import { SheetTabGrid } from "@/components/sheets/grid/sheet/SheetTabGrid";
import type { SheetSnapshot } from "@/components/sheets/grid/sheet/types";
import { useSheetOps } from "@/components/sheets/grid/sheet/useSheetOps";

const side = (color: string) => ({ color, style: "medium" as const });
const MAGENTA = "#ff00ff";
const base = { num_fmt: null, b: false, i: false, u: false, h: null };
const text = (r: number, c: number, s: string, style: number) => ({ r, c, i: s, f: s, s: style, v: { t: "s" as const, v: s } });

const snapshot: SheetSnapshot = {
  rows: 40,
  cols: 8,
  cells: [
    text(0, 0, "MERGED", 1),
    text(2, 3, "box", 0),
    text(6, 6, "STRIKE", 3),
  ],
  styles: [
    { id: 1, ...base, color: "#ff0000" },
    { id: 2, ...base, borders: { top: side(MAGENTA), right: null, bottom: null, left: side(MAGENTA) } },
    { id: 3, ...base, color: "#00a000", strike: true },
    { id: 4, ...base, borders: { top: side(MAGENTA), right: side(MAGENTA), bottom: null, left: null } },
    { id: 5, ...base, borders: { top: null, right: null, bottom: side(MAGENTA), left: side(MAGENTA) } },
    { id: 6, ...base, borders: { top: null, right: side(MAGENTA), bottom: side(MAGENTA), left: null } },
  ],
  col_widths: Object.fromEntries(Array.from({ length: 8 }, (_, i) => [String(i), 100])),
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  truncated: false,
  merges: [{ r0: 0, c0: 0, r1: 1, c1: 1 }],
} as unknown as SheetSnapshot;
// D4:E5 carries the outer border of the range.
for (const [r, c, s] of [[3, 3, 2], [3, 4, 4], [4, 3, 5], [4, 4, 6]] as const) snapshot.cells.push({ r, c, i: "", f: "", s, v: null } as never);

function Harness() {
  const [rev, setRev] = useState(1);
  const source = useMemo(() => new SheetCellSource(snapshot, { tab: "t1" }), []);
  const ops = useSheetOps({ ws: "acme", workbookId: "wb1", tab: "t1", session: "s1", rev, source, onReload: () => setRev(r => r) });
  return (
    <div style={{ width: 1100, height: 400 }}>
      <SheetTabGrid ws="acme" workbookId="wb1" source={source} ops={ops} tab="t1" mode="light" canWrite={false} functions={FUNCTIONS} />
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(<Harness />);
