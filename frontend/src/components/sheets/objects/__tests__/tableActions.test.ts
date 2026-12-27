import { describe, expect, it } from "vitest";
import { COLUMNS } from "../../grid/__tests__/fakeSheetsServer";
import { table } from "../../grid/__tests__/fakeObjectsServer";
import { FORMAT_CHOICES } from "../../doc/formatCell";
import type { TableObject } from "../../doc/objects";
import { tableActions } from "../tableActions";
import { chipsThatFit } from "../TableFilters";

const START = table({
  size: { rows: 7, cols: 3 },
  columns: [{ id: "status", width: 80, label: "State" }],
  order: ["status", "order_id", "paid", "day", "created"],
  sort: [{ column: "day", dir: "asc" }],
  filters: [{ column: "status", op: "eq", values: ["x"] }],
  calculated: [{ id: "c_net", name: "Net", formula: "=1" }],
  frozen: { columns: 1 },
  styles: { header: { b: true } },
});

/** Runs one action against `newest`, while the screen still shows START. */
function after(run: (a: ReturnType<typeof tableActions>) => unknown, newest = START): TableObject {
  let now = newest;
  run(tableActions({ meta: COLUMNS, table: START, change: fn => { now = fn(now); } }));
  return now;
}
const money = FORMAT_CHOICES.findIndex(c => c.format.kind !== "general");

describe("tableActions: each action changes its own field and nothing else", () => {
  it.each<[string, (a: ReturnType<typeof tableActions>) => unknown, Partial<TableObject>]>([
    ["sort", a => a.sort("paid", "desc"), { sort: [{ column: "paid", dir: "desc" }] }],
    ["clear sort", a => a.sort("day", null), { sort: [] }],
    ["filter", a => a.filter({ column: "paid", op: "eq", values: ["true"] }), { filters: [{ column: "paid", op: "eq", values: ["true"] }, { column: "status", op: "eq", values: ["x"] }] }],
    ["hide", a => a.hide("status", true), { columns: [{ id: "status", width: 80, label: "State", hidden: true }] }],
    ["rename label", a => a.label("status", "Status now"), { columns: [{ id: "status", width: 80, label: "Status now" }] }],
    ["format", a => a.format("status", money), { columns: [{ id: "status", width: 80, label: "State", format: FORMAT_CHOICES[money]!.format }] }],
    ["freeze", a => a.freezeUpTo("paid"), { frozen: { columns: 3 } }],
    ["move", a => a.move("order_id", 1), { order: ["status", "paid", "order_id", "day", "created"] }],
    ["rename a calculated column", a => a.renameCalc!("c_net", "Gross"), { calculated: [{ id: "c_net", name: "Gross", formula: "=1" }] }],
  ])("%s", (_what, run, changed) => {
    expect(after(run)).toEqual({ ...START, ...changed });
  });

  it("show brings a hidden column back", () => {
    const hidden = after(a => a.hide("status", true));
    expect(after(a => a.hide("status", false), hidden).columns).toEqual([{ id: "status", width: 80, label: "State", hidden: false }]);
  });

  it("is built on the newest table: what changed since the screen was drawn stays", () => {
    const newest = { ...START, name: "Renamed", anchor: { r: 9, c: 9 }, filters: [], columns: [{ id: "status", width: 80, hidden: true }] };
    expect(after(a => a.sort("paid", "asc"), newest)).toEqual({ ...newest, sort: [{ column: "paid", dir: "asc" }] });
    // Hidden meanwhile: it no longer counts among the frozen ones.
    expect(after(a => a.freezeUpTo("paid"), newest).frozen).toEqual({ columns: 2 });
  });

  it("a name a calculated column may not have is refused at once and changes nothing", () => {
    let calls = 0;
    const actions = tableActions({ meta: COLUMNS, table: START, change: () => { calls += 1; } });
    expect(actions.renameCalc!("c_net", "")).toEqual(expect.any(String));
    expect(calls).toBe(0);
  });
});

describe("chipsThatFit", () => {
  it.each([[200, 3, 0], [399, 3, 0], [400, 3, 1], [560, 3, 2], [2000, 3, 3], [560, 1, 1]])("in a caption of %i px, of %i filters %i stand in it", (width, count, fit) => {
    expect(chipsThatFit(width, count)).toBe(fit);
  });
});
