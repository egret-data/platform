// E2E-only page (served by the Vite dev server, never built): connected tables over the real sheet grid, or, with `zoom`, over
// a bare scroller laid out as the grid lays itself out at that zoom. The API is mocked by the spec. Query: `tables` (how many,
// 0 for the grid alone), `zoom`, `theme=dark`.
import { useMemo, useRef, useState } from "react";
import ReactDOM from "react-dom/client";
import { MemoryRouter } from "react-router-dom";
import "@/index.css";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { TableObject as TableObjectDoc } from "@/components/sheets/doc/objects";
import { SheetCellSource } from "@/components/sheets/grid/sheet/SheetCellSource";
import { SheetTabGrid } from "@/components/sheets/grid/sheet/SheetTabGrid";
import type { SheetSnapshot } from "@/components/sheets/grid/sheet/types";
import type { SheetOps } from "@/components/sheets/grid/sheet/useSheetOps";
import { HostObjects, type HostGeometry } from "@/components/sheets/objects/HostObjects";
import { TableObject, type TableHandle } from "@/components/sheets/objects/TableObject";

const params = new URLSearchParams(location.search);
const count = Number(params.get("tables") ?? 1);
const zoom = Number(params.get("zoom") ?? 1);
const mode = params.get("theme") === "dark" ? "dark" : "light";
document.documentElement.classList.toggle("dark", mode === "dark");

const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
const tables = ([
  { type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 10, cols: 3 }, source },
  { type: "table", id: "o2", name: "Orders again", anchor: { r: 2, c: 5 }, size: { rows: 12, cols: 2 }, source },
  { type: "table", id: "o3", name: "Below", anchor: { r: 18, c: 1 }, size: { rows: 8, cols: 5 }, source },
] satisfies TableObjectDoc[]).slice(0, count);

const snapshot: SheetSnapshot = { rows: 100_000, cols: 40, cells: [{ r: 0, c: 0, i: "Sheet cell", v: { t: "s", v: "Sheet cell" }, f: null, s: 0 }], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: { "1": 131, "2": 90 }, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };
const ops = { submit: async () => {}, undo: async () => {}, redo: async () => {}, canUndo: false, canRedo: false, pending: 0, problem: null, kept: null } as unknown as SheetOps;
const handles: Record<string, TableHandle | null> = {};
(window as unknown as { tables: typeof handles }).tables = handles;

function Tables({ host }: { host: HostGeometry }) {
  const [selected, setSelected] = useState<string | null>(null);
  const { columns } = host;
  const widths = useMemo(() => Object.fromEntries(tables.map(t => [t.id, columns.slice(t.anchor.c, t.anchor.c + t.size.cols).map(c => c.width)])), [columns]);
  return (
    <HostObjects
      {...host}
      objects={tables}
      selectedId={selected}
      onSelect={setSelected}
      renderObject={(o, box, s) => (
        <TableObject
          ws="acme"
          workbookId="wb1"
          table={o as TableObjectDoc}
          header={null}
          box={box}
          active={s.selected}
          mode={mode}
          canWrite
          zoom={host.zoom}
          captionHeight={host.rowHeight(o.anchor.r)}
          headerHeight={host.rowHeight(o.anchor.r + 1)}
          colWidths={widths[o.id]!}
          handleRef={h => {
            handles[o.id] = h;
          }}
        />
      )}
    />
  );
}

/** What the sheet's grid is at a zoom: every column and row a rounded number of pixels, 46 x 24 of markers and header. */
function BareHost() {
  const frame = useRef<HTMLDivElement | null>(null);
  const px = (n: number) => Math.round(n * zoom);
  const columns = useMemo(() => Array.from({ length: 40 }, (_, i) => ({ width: Math.round((i === 1 ? 131 : i === 2 ? 90 : 100) * zoom) })), []);
  const [sized] = useState({});
  return (
    <div ref={frame} className="relative h-screen w-full overflow-hidden">
      <div className="dvn-scroller absolute inset-0 overflow-auto">
        <div style={{ width: 46 + 4000 * zoom, height: 24 + 100_000 * px(21) }} />
      </div>
      <Tables host={{ frame, columns, rowCount: 100_000, defaultRowHeight: 21, sizedRows: sized, rowHeight: () => px(21), frozenCols: 0, marker: 46, header: 24, zoom }} />
    </div>
  );
}

function Sheet() {
  const cells = useMemo(() => new SheetCellSource(snapshot, { tab: "t1" }), []);
  return (
    <div className="flex h-screen flex-col">
      <SheetTabGrid ws="acme" workbookId="wb1" source={cells} ops={ops} tab="t1" mode={mode} canWrite={false} functions={[]} objectLayer={count === 0 ? undefined : host => <Tables host={host} />} />
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <MemoryRouter>
    <TooltipProvider>{params.has("zoom") ? <BareHost /> : <Sheet />}</TooltipProvider>
  </MemoryRouter>,
);
