import { describe, expect, it } from "vitest";
import type { CellOp } from "@/api/generated/model";
import { DESCRIBE_LIMIT, canReapply, describeOps } from "./reapply";

describe("canReapply", () => {
  const u = (baseRev: number) => ({ baseRev, ops: [] as CellOp[] });

  it("allows it when nothing moved since the ops were made (baseRev >= layout_rev)", () => {
    expect(canReapply(u(10), { layout_rev: 10 })).toBe(true);
    expect(canReapply(u(10), { layout_rev: 3 })).toBe(true);
    expect(canReapply(u(0), { layout_rev: 0 })).toBe(true);
  });

  it("reapply is refused after a row insert (layout_rev moved past baseRev)", () => {
    expect(canReapply(u(10), { layout_rev: 11 })).toBe(false);
  });

  it("reapply is refused after a tab or column rename (the server moves layout_rev on every rename)", () => {
    // A rename changes what "Plan!B7" or a column header means, so the server bumps layout_rev (S5 B-side).
    // canReapply does not look at names: the moved revision alone refuses the replay.
    const keptBeforeRename = u(41);
    expect(canReapply(keptBeforeRename, { layout_rev: 42 })).toBe(false);
  });

  it("refuses values that are not revisions", () => {
    expect(canReapply(u(Number.NaN), { layout_rev: 1 })).toBe(false);
    expect(canReapply(u(5), { layout_rev: Number.NaN })).toBe(false);
    expect(canReapply(u(Number.POSITIVE_INFINITY), { layout_rev: 1 })).toBe(false);
    expect(canReapply(u(-1), { layout_rev: -2 })).toBe(false);
  });
});

const R = (r0: number, c0: number, r1: number, c1: number) => ({ r0, c0, r1, c1 });

describe("describeOps, one row per kind", () => {
  it.each<[string, CellOp, { tab: string; cell: string; text: string }[]]>([
    ["set", { op: "set", tab: "s1", r: 1, c: 2, input: "=SUM(A1:A3)" }, [{ tab: "s1", cell: "C2", text: "=SUM(A1:A3)" }]],
    ["set to empty", { op: "set", tab: "s1", r: 0, c: 0, input: "" }, [{ tab: "s1", cell: "A1", text: "Empty" }]],
    [
      "set_range",
      { op: "set_range", tab: "s1", r: 4, c: 25, inputs: [["a", "b"], ["c"]] },
      [
        { tab: "s1", cell: "Z5", text: "a" },
        { tab: "s1", cell: "AA5", text: "b" },
        { tab: "s1", cell: "Z6", text: "c" },
      ],
    ],
    ["set_all", { op: "set_all", tab: "s1", range: R(0, 0, 2, 1), input: "0" }, [{ tab: "s1", cell: "A1:B3", text: "0" }]],
    [
      "copy",
      { op: "copy", tab: "s1", src: { tab: "s1", range: R(0, 0, 1, 0) }, dst: R(5, 5, 6, 5), mode: "values" },
      [{ tab: "s1", cell: "F6:F7", text: "Copied values from A1:A2" }],
    ],
    ["move", { op: "move", tab: "s1", src: { tab: "s1", range: R(0, 0, 0, 0) }, dst: { r: 9, c: 1 } }, [{ tab: "s1", cell: "B10", text: "Moved from A1" }]],
    [
      "fill as a series",
      { op: "fill", tab: "s1", src: R(0, 0, 1, 0), dst: R(0, 0, 9, 0), series: true },
      [{ tab: "s1", cell: "A1:A10", text: "Filled a series from A1:A2" }],
    ],
    ["clear contents", { op: "clear", tab: "s1", range: R(0, 0, 0, 0), what: "contents" }, [{ tab: "s1", cell: "A1", text: "Cleared values" }]],
    ["clear formats", { op: "clear", tab: "s1", range: R(0, 0, 0, 0), what: "formats" }, [{ tab: "s1", cell: "A1", text: "Cleared formatting" }]],
    ["clear all", { op: "clear", tab: "s1", range: R(0, 0, 0, 0), what: "all" }, [{ tab: "s1", cell: "A1", text: "Cleared values and formatting" }]],
    [
      "format",
      { op: "format", tab: "s1", range: R(1, 1, 2, 2), style: { b: true, i: null, num_fmt: "0%", h: "center" } },
      [{ tab: "s1", cell: "B2:C3", text: "Bold, not italic, number format 0%, align center" }],
    ],
    ["format reset", { op: "format", tab: "s1", range: R(0, 0, 0, 0), style: { num_fmt: null, h: null } }, [{ tab: "s1", cell: "A1", text: "Automatic number format, default alignment" }]],
    ["insert one row", { op: "insert_rows", tab: "s1", at: 2, count: 1 }, [{ tab: "s1", cell: "3", text: "Inserted 1 row" }]],
    ["delete rows", { op: "delete_rows", tab: "s1", at: 2, count: 3 }, [{ tab: "s1", cell: "3:5", text: "Deleted 3 rows" }]],
    ["insert columns", { op: "insert_cols", tab: "s1", at: 2, count: 2 }, [{ tab: "s1", cell: "C:D", text: "Inserted 2 columns" }]],
    ["delete one column", { op: "delete_cols", tab: "s1", at: 0, count: 1 }, [{ tab: "s1", cell: "A", text: "Deleted 1 column" }]],
    ["resize", { op: "resize", tab: "s1", cols: { "0": 120, "3": 80 }, rows: { "4": 30 } }, [{ tab: "s1", cell: "", text: "Resized 2 columns and 1 row" }]],
    ["resize nothing", { op: "resize", tab: "s1", cols: null, rows: null }, [{ tab: "s1", cell: "", text: "Resized 0 columns and 0 rows" }]],
    ["freeze", { op: "freeze", tab: "s1", rows: 1, columns: 2 }, [{ tab: "s1", cell: "", text: "Froze 1 row and 2 columns" }]],
    ["unfreeze", { op: "freeze", tab: "s1", rows: 0, columns: 0 }, [{ tab: "s1", cell: "", text: "Unfroze rows and columns" }]],
  ])("%s", (_name, op, rows) => {
    expect(describeOps([op])).toEqual(rows);
  });

  it("a missing tab is the active tab, shown as empty", () => {
    expect(describeOps([{ op: "set", r: 0, c: 0, input: "x" }])).toEqual([{ tab: "", cell: "A1", text: "x" }]);
    expect(describeOps([{ op: "set", tab: null, r: 0, c: 0, input: "x" }])[0]!.tab).toBe("");
  });

  it("a reversed range is shown top-left first", () => {
    expect(describeOps([{ op: "set_all", tab: "s1", range: R(3, 2, 1, 0), input: "y" }])[0]!.cell).toBe("A2:C4");
  });

  it("an op kind it does not know yet is one row, not an error", () => {
    const future = { op: "comment_attach", tab: "s1", range: R(0, 0, 1, 1) } as unknown as CellOp;
    expect(describeOps([future])).toEqual([{ tab: "s1", cell: "", text: "Other change" }]);
  });

  it("no ops, no rows", () => {
    expect(describeOps([])).toEqual([]);
  });

  it("keeps the order the ops were typed in", () => {
    const ops: CellOp[] = [
      { op: "set", tab: "s2", r: 0, c: 0, input: "first" },
      { op: "insert_rows", tab: "s1", at: 0, count: 1 },
      { op: "set", tab: "s1", r: 0, c: 0, input: "last" },
    ];
    expect(describeOps(ops).map(r => r.text)).toEqual(["first", "Inserted 1 row", "last"]);
  });
});

describe("describeOps, the cap", () => {
  const grid = (n: number): string[][] => Array.from({ length: n }, (_, r) => Array.from({ length: n }, (_, c) => `${r},${c}`));

  it("10,000 cells are capped at 500 rows plus one row with the count", () => {
    expect(DESCRIBE_LIMIT).toBe(500);
    const rows = describeOps([{ op: "set_range", tab: "s1", r: 0, c: 0, inputs: grid(100) }]);
    expect(rows).toHaveLength(501);
    expect(rows[499]).toEqual({ tab: "s1", cell: "CV5", text: "4,99" });
    expect(rows[500]).toEqual({ tab: "", cell: "", text: "9,500 more changes" });
  });

  it("counts the rest across ops", () => {
    const ops: CellOp[] = Array.from({ length: 502 }, (_, i) => ({ op: "set", tab: "s1", r: i, c: 0, input: "v" }));
    ops.push({ op: "set_range", tab: "s1", r: 0, c: 1, inputs: [["a", "b", "c"]] });
    const rows = describeOps(ops);
    expect(rows).toHaveLength(501);
    expect(rows[500]!.text).toBe("5 more changes");
  });

  it("one over the cap says 1 more change", () => {
    const ops: CellOp[] = Array.from({ length: 501 }, (_, i) => ({ op: "set", tab: "s1", r: i, c: 0, input: "v" }));
    expect(describeOps(ops)[500]!.text).toBe("1 more change");
  });

  it("exactly at the cap has no count row", () => {
    const ops: CellOp[] = Array.from({ length: 500 }, (_, i) => ({ op: "set", tab: "s1", r: i, c: 0, input: "v" }));
    expect(describeOps(ops)).toHaveLength(500);
  });

  it("a ragged range counts only the cells it has", () => {
    const rows = describeOps([{ op: "set_range", tab: "s1", r: 0, c: 0, inputs: [["a"], [], ["b", "c"]] }]);
    expect(rows.map(r => r.cell)).toEqual(["A1", "A3", "B3"]);
  });
});
