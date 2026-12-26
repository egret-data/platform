// E2E-only page (served by the Vite dev server, never built): coloured boxes in the object layer over the real sheet grid.
// The cells under each box are filled with the box's own colour, so a test can read from the canvas where those cells are drawn
// and compare that with where the box is. Query: `frozen` (columns), `layer=0` (the grid alone, for the scroll measurement).
import { useMemo, useState } from "react";
import ReactDOM from "react-dom/client";
import "@/index.css";
import type { SheetObject } from "@/api/generated/model";
import { TooltipProvider } from "@/components/ui/tooltip";
import { footprintOf } from "@/components/sheets/doc/objects";
import { SheetCellSource } from "@/components/sheets/grid/sheet/SheetCellSource";
import { SheetTabGrid } from "@/components/sheets/grid/sheet/SheetTabGrid";
import type { SheetSnapshot } from "@/components/sheets/grid/sheet/types";
import type { SheetOps } from "@/components/sheets/grid/sheet/useSheetOps";
import { HostObjects } from "@/components/sheets/objects/HostObjects";

const params = new URLSearchParams(location.search);
const frozen = Number(params.get("frozen") ?? 0);
const withLayer = params.get("layer") !== "0";

const SQL = { type: "sql" as const, database_id: "db1", sql: "SELECT 1" };
const table = (id: string, r: number, c: number, rows: number, cols: number): SheetObject => ({ type: "table", id, name: `Table ${id}`, anchor: { r, c }, size: { rows, cols }, source: SQL });
/** `red` near the top, `lime` further down and right, `blue` at the end of the sheet; `fixed` starts in the frozen columns. */
const objects: SheetObject[] = [table("red", 4, 3, 6, 3), table("lime", 40, 4, 12, 4), table("blue", 99_970, 3, 10, 2), ...(frozen > 0 ? [table("aqua", 16, 0, 4, 4)] : [])];
const FILL: Record<string, string> = { red: "#ff0000", lime: "#00ff00", blue: "#0000ff", aqua: "#00ffff" };

const snapshot: SheetSnapshot = {
  rows: 100_000,
  cols: 40,
  cells: objects.flatMap((o, i) => {
    const f = footprintOf(o)!;
    const out: SheetSnapshot["cells"] = [];
    for (let r = f.r0; r <= f.r1; r++) for (let c = f.c0; c <= f.c1; c++) out.push({ r, c, i: null, v: { t: "null" }, f: null, s: i + 1 });
    return out;
  }),
  styles: objects.map((o, i) => ({ id: i + 1, num_fmt: null, b: false, i: false, u: false, h: null, fill: FILL[o.id] })),
  col_widths: { "0": 70, "3": 131, "5": 90 },
  row_heights: { "1": 60, "5": 33, "45": 80, "99972": 47 },
  frozen: { rows: 0, columns: frozen },
  truncated: false,
  merges: [],
};

const ops = { submit: async () => {}, undo: async () => {}, redo: async () => {}, canUndo: false, canRedo: false, pending: 0, problem: null, kept: null } as unknown as SheetOps;

function Harness() {
  const source = useMemo(() => new SheetCellSource(snapshot, { tab: "t1" }), []);
  const [selected, setSelected] = useState<string | null>(null);
  // The spec resizes a row as another editor's op would.
  (window as unknown as { resizeRow: (r: number, px: number) => void }).resizeRow = (r, px) => source.applyLayout([{ op: "resize", rows: { [String(r)]: px } }]);
  return (
    <TooltipProvider>
      <div style={{ height: "100vh", display: "flex", flexDirection: "column" }}>
        <SheetTabGrid
          ws="acme"
          workbookId="wb1"
          source={source}
          ops={ops}
          tab="t1"
          mode="light"
          canWrite={false}
          functions={[]}
          objectLayer={
            withLayer
              ? (host) => (
                  <HostObjects
                    {...host}
                    objects={objects}
                    selectedId={selected}
                    onSelect={setSelected}
                    renderObject={(o, _box, s) => <div data-testid={`box-${o.id}`} data-selected={s.selected} data-visible={s.visible} className="size-full" style={{ background: "rgb(120 120 120)" }} />}
                  />
                )
              : undefined
          }
        />
      </div>
    </TooltipProvider>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(<Harness />);
