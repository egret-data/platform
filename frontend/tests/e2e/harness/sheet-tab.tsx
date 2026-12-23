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

const params = new URLSearchParams(location.search);
const dark = params.get("theme") === "dark";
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
};

function Harness() {
  const [rev, setRev] = useState(1);
  const source = useMemo(() => new SheetCellSource(snapshot, { tab: "t1" }), []);
  const ops = useSheetOps({ ws: "acme", workbookId: "wb1", tab: "t1", session: "s1", rev, source, onReload: () => setRev(r => r) });
  return (
    <div style={{ width: 1100, height: 620 }} className="border">
      <SheetTabGrid ws="acme" workbookId="wb1" source={source} ops={ops} tab="t1" mode={dark ? "dark" : "light"} canWrite functions={FUNCTIONS} />
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root")!).render(<Harness />);
