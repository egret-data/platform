// E2E-only page (served by the Vite dev server, never built): one sheet tab grid, because the S2 tab strip that
// mounts it in the app lands on another branch. The spec mocks `/api` with `page.route`.
import { useMemo, useState } from "react";
import ReactDOM from "react-dom/client";
import "@/index.css";
import { FUNCTIONS } from "@/components/sheets/formula/fixtures";
import { SheetCellSource } from "@/components/sheets/grid/sheet/SheetCellSource";
import { SheetTabGrid } from "@/components/sheets/grid/sheet/SheetTabGrid";
import type { SheetSnapshot } from "@/components/sheets/grid/sheet/types";
import { useSheetOps } from "@/components/sheets/grid/sheet/useSheetOps";
import type { SheetGridApi } from "@/components/sheets/shell/gridApi";
import { MenuBar } from "@/components/sheets/shell/MenuBar";
import { buildActions, type ShellContext } from "@/components/sheets/shell/menuModel";
import { useSidePanel, type PanelKind } from "@/components/sheets/shell/panels";
import { SidePanel } from "@/components/sheets/shell/SidePanel";
import { Toolbar } from "@/components/sheets/shell/Toolbar";
import { TooltipProvider } from "@/components/ui/tooltip";

const noop = () => undefined;
const actions = buildActions();

const params = new URLSearchParams(location.search);
const dark = params.get("theme") === "dark";
const readOnly = params.get("readonly") === "1";
document.documentElement.classList.toggle("dark", dark);

const snapshot: SheetSnapshot = {
  rows: 40,
  cols: 8,
  cells: [
    { r: 0, c: 0, i: "Region", v: { t: "s", v: "Region" }, f: "Region", s: 1 },
    { r: 0, c: 1, i: "Revenue", v: { t: "s", v: "Revenue" }, f: "Revenue", s: 1 },
    ...["Hà Nội", "Đà Nẵng", "TP. Hồ Chí Minh", "Cần Thơ", "Huế"].flatMap((name, i) => [
      { r: i + 1, c: 0, i: name, v: { t: "s" as const, v: name }, f: name, s: 0 },
      { r: i + 1, c: 1, i: String((i + 1) * 1250.5), v: { t: "n" as const, v: String((i + 1) * 1250.5) }, f: String((i + 1) * 1250.5), s: 0 },
    ]),
    { r: 1, c: 2, i: "=B2*2", v: { t: "n", v: "2501" }, f: "2501", s: 0 },
  ],
  styles: [{ id: 1, num_fmt: null, b: true, i: false, u: false, h: null }],
  col_widths: { "0": 140 },
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  truncated: false,
  merges: [],
};

function Harness() {
  const [rev, setRev] = useState(1);
  const source = useMemo(() => new SheetCellSource(snapshot, { tab: "t1" }), []);
  const ops = useSheetOps({ ws: "acme", workbookId: "wb1", tab: "t1", session: "s1", rev, source, onReload: () => setRev(r => r) });
  const side = useSidePanel();
  const [grid, setGrid] = useState<SheetGridApi | null>(null);
  // The workbook screen's real menu bar and toolbar over this one grid; every item that needs the rest of the screen is inert.
  const ctx: ShellContext = {
    writable: !readOnly, canCreate: true, canTrash: false, trashing: false, tab: "sheet", canUndo: false, canRedo: false, undo: noop, redo: noop,
    sheetGrid: grid, panel: side.panel?.kind ?? null,
    togglePanel: (kind: PanelKind) => (side.panel?.kind === kind ? side.close() : side.open({ kind })), gridlines: true, setGridlines: noop,
    insert: { pivot: { why: "Not in this harness", sourceKey: null }, chart: { why: "Not in this harness", source: null } },
    tabLimitWhy: null, insertPivot: noop, insertChart: noop, insertSheet: noop, insertDataTab: noop, canRefresh: false, refresh: noop,
    canGoToRow: false, goToRow: noop, newWorkbook: noop, openList: noop, makeCopy: noop, moveToTrash: noop, customFormat: noop, confirmMerge: noop,
    openShortcuts: noop, openDocs: noop, canExport: false, exportSelection: null, exportAs: noop, canImport: false, importFile: noop,
  };
  return (
    <TooltipProvider>
      <div style={{ width: 1100 }}>
        <MenuBar actions={actions} ctx={ctx} />
        <Toolbar actions={actions} ctx={ctx} />
      </div>
      <div style={{ width: 1100, height: 620 }} className="flex border">
        <div className="min-w-0 flex-1">
        <SheetTabGrid ws="acme" workbookId="wb1" source={source} ops={ops} tab="t1" mode={dark ? "dark" : "light"} canWrite={!readOnly} functions={FUNCTIONS} onApi={setGrid} />
        </div>
        <SidePanel panel={side.panel} onClose={side.close}><p className="p-3 text-sm">Panel body</p></SidePanel>
      </div>
    </TooltipProvider>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(<Harness />);
