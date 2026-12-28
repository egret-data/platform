import { describe, expect, it } from "vitest";
import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import { makeAxis } from "../../geometry";
import { chartOps, type ChartObjectDoc } from "../chartOps";
import { chartDrag, dragChart, type ChartGrip } from "../chartPlace";

const chart = (id: string, more: Partial<ChartObjectDoc> = {}): ChartObjectDoc => ({ type: "chart", id, name: `Chart ${id}`, anchor: { r: 2, c: 1 }, px: { w: 480, h: 300 }, viz: { source: { tab: "o1" }, viz_type: "bar", params: {}, filters: [] } as never, ...more });
const table: SheetObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 0, c: 0 }, size: { rows: 5, cols: 2 }, source: { type: "sql", database_id: "d", sql: "SELECT 1" } };
const A = chart("a");
const B = chart("b");
const C = chart("c");

describe("chartOps", () => {
  it("a move, a size or a name that changes nothing is no op", () => {
    expect([chartOps.move(A, { r: 2, c: 1 }), chartOps.resize(A, { w: 480, h: 300 }), chartOps.rename(A, " Chart a "), chartOps.rename(A, "  ")]).toEqual([[], [], [], []]);
    expect(chartOps.move(A, { r: 2, c: 2 })).toEqual([{ op: "object_move", id: "a", anchor: { r: 2, c: 2 } }]);
    expect(chartOps.resize(A, { w: 481, h: 300 })).toEqual([{ op: "object_resize", id: "a", px: { w: 481, h: 300 } }]);
    expect(chartOps.rename(A, " Revenue ")).toMatchObject([{ op: "object_update", object: { id: "a", name: "Revenue" } }]);
    expect(chartOps.remove(A)).toEqual([{ op: "object_delete", id: "a" }]);
  });

  // The list, last on top; a table between two charts is not a step.
  const list = [A, table, B, C];
  it.each([
    ["a", "front", 3],
    ["a", "forward", 2],
    ["b", "forward", 3],
    ["b", "backward", 0],
    ["c", "backward", 2],
    ["c", "back", 0],
  ] as const)("%s %s goes to place %i of the list", (id, to, index) => {
    expect(chartOps.order(list, id, to)).toEqual([{ op: "object_order", id, index }]);
    const next = list.filter(o => o.id !== id);
    next.splice(index, 0, list.find(o => o.id === id)!);
    const charts = (l: readonly SheetObject[]) => l.filter(o => o.type === "chart").map(o => o.id);
    const was = charts(list).indexOf(id);
    const want = to === "front" ? 2 : to === "back" ? 0 : to === "forward" ? was + 1 : was - 1;
    expect(charts(next).indexOf(id)).toBe(want);
  });

  it("no op for a chart that is there already, alone, or gone", () => {
    expect([chartOps.order(list, "c", "front"), chartOps.order(list, "c", "forward"), chartOps.order(list, "a", "back"), chartOps.order(list, "a", "backward"), chartOps.order([table, A], "a", "front"), chartOps.order(list, "gone", "front")]).toEqual([[], [], [], [], [], []]);
  });

  it("a copy has an id and a name of its own, lies one cell on, and is never one that fills a sheet", () => {
    const doc = { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [table, A] }] } as WorkbookDoc;
    const [op] = chartOps.duplicate(doc, { ...A, fill_sheet: true, home: { tab: "s2", anchor: { r: 0, c: 0 } } });
    expect(op).toEqual({ op: "object_insert", object: { ...A, id: "o2", name: "Chart a (2)", anchor: { r: 3, c: 2 } } });
  });
});

describe("where a dragged chart lands", () => {
  const rows = makeAxis(100, 21, new Map());
  const cols = makeAxis(26, 120, new Map([[3, 50]]));
  const from = { anchor: { r: 10, c: 5 }, px: { w: 480, h: 300 } };
  const box = { x: cols.offset(5), y: rows.offset(10), w: 480, h: 300 };
  const go = (grip: ChartGrip, dx: number, dy: number, zoom = 1) => dragChart(grip, from, { ...box, w: 480 * zoom, h: 300 * zoom }, dx, dy, rows, cols, zoom);

  it("the corner takes the nearest cell and the size stays; it stops at the sheet's edges", () => {
    expect(go("move", 70, 12)).toEqual({ anchor: { r: 11, c: 6 }, px: from.px });
    expect(go("move", -9999, -9999)).toEqual({ anchor: { r: 0, c: 0 }, px: from.px });
    expect(go("move", 99999, 99999)).toEqual({ anchor: { r: 99, c: 25 }, px: from.px });
  });

  it("the far sides go by single pixels, at 100 % whatever the zoom, within the server's limits", () => {
    expect(go("e", 13, 99)).toEqual({ ...from, px: { w: 493, h: 300 } });
    expect(go("s", 99, 13)).toEqual({ ...from, px: { w: 480, h: 313 } });
    expect(go("se", 30, 30, 1.5)).toEqual({ ...from, px: { w: 500, h: 320 } });
    expect(go("se", -9999, -9999)).toEqual({ ...from, px: { w: 120, h: 80 } });
    expect(go("se", 99999, 99999)).toEqual({ ...from, px: { w: 4000, h: 4000 } });
  });

  it("the near sides move the corner to a cell and leave the far ends where they are", () => {
    for (const [grip, dx, dy] of [["w", -130, 0], ["n", 0, -40], ["nw", -300, 60], ["nw", 130, -90]] as const) {
      const to = go(grip, dx, dy);
      expect(cols.offset(to.anchor.c) + to.px.w, grip).toBe(box.x + 480);
      expect(rows.offset(to.anchor.r) + to.px.h, grip).toBe(box.y + 300);
    }
    expect(go("w", -130, 0)).toEqual({ anchor: { r: 10, c: 4 }, px: { w: 600, h: 300 } });
    expect(go("sw", 0, 10)).toEqual({ anchor: from.anchor, px: { w: 480, h: 310 } });
  });

  it("the near sides stop inside the limits too", () => {
    const small = go("nw", 9999, 9999);
    expect([small.px.w >= 120, small.px.h >= 80]).toEqual([true, true]);
    expect(small.anchor.c).toBeLessThan(9);
    const big = dragChart("w", { ...from, px: { w: 3990, h: 300 } }, { ...box, w: 3990 }, -9999, 0, rows, cols, 1);
    expect(big.px.w).toBeLessThanOrEqual(4000);
  });

  it("a near side is one request of two ops, the size first; a far side and a move are one op", () => {
    const { ops } = chartDrag(chart("a", from), 1);
    expect(ops(from, go("e", 13, 0)).map(o => o.op)).toEqual(["object_resize"]);
    expect(ops(from, go("move", 130, 0)).map(o => o.op)).toEqual(["object_move"]);
    expect(ops(from, go("nw", -130, -40)).map(o => o.op)).toEqual(["object_resize", "object_move"]);
    expect(ops(from, from)).toEqual([]);
  });
});
