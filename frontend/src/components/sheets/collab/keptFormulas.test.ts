import { describe, expect, it } from "vitest";
import type { SheetTab, WorkbookDoc } from "@/api/generated/model";
import type { CellOp } from "../grid/sheet/types";
import { changedNames, splitKeptOps, tabNamesIn } from "./keptFormulas";

const tab = (key: string, name: string): SheetTab => ({ key, name, kind: "sheet", content: `sha256:${key}` });
const doc = (...tabs: SheetTab[]): WorkbookDoc => ({ schema: 1, tabs, active_tab: tabs[0]!.key });
const set = (input: string, r = 0, c = 0, t: string | null = "m1"): CellOp => ({ op: "set", tab: t, r, c, input });

describe("tabNamesIn", () => {
  it("reads unquoted, quoted and structured tab names, folded", () => {
    expect(tabNamesIn("=Plan!A1+'My tab'!B2:C3+Sales[Net]+'Q1 ''24'!A:A")).toEqual({
      names: ["plan", "my tab", "sales", "q1 '24"],
      unsure: false,
    });
  });

  it("does not count a name inside a text string", () => {
    expect(tabNamesIn('="Plan!A1"&"\'My tab\'!B2"')).toEqual({ names: [], unsure: false });
  });

  it("reads the whole name, not a prefix of it", () => {
    expect(tabNamesIn("=Plan2!A1")).toEqual({ names: ["plan2"], unsure: false });
  });

  it("is unsure about INDIRECT, an unterminated string or quote, and text it cannot read", () => {
    expect(tabNamesIn('=INDIRECT("Plan!A1")').unsure).toBe(true);
    expect(tabNamesIn('=indirect(A1)').unsure).toBe(true);
    expect(tabNamesIn('="Plan').unsure).toBe(true);
    expect(tabNamesIn("='Plan!A1").unsure).toBe(true);
    expect(tabNamesIn("=Plan!Total").unsure).toBe(true);
    expect(tabNamesIn("=Ventes·2024!A1").unsure).toBe(true);
  });

  it("counts a bare name as a possible tab name", () => {
    expect(tabNamesIn("=SUM(Plan)").names).toEqual(["plan"]);
  });

  it("reads nothing from plain values", () => {
    expect(tabNamesIn("Plan!A1")).toEqual({ names: [], unsure: false });
    expect(tabNamesIn("")).toEqual({ names: [], unsure: false });
  });
});

describe("changedNames", () => {
  it("lists a name whose tab is different after the merge, folded", () => {
    // Mine renamed m1 to "Budget"; they took "Budget" for t1, so the merge gave m1 "Budget (2)".
    const mine = doc(tab("m1", "Budget"), tab("t1", "Costs"));
    const merged = doc(tab("m1", "Budget (2)"), tab("t1", "budget"));
    expect([...changedNames(mine, merged)].sort()).toEqual(["budget", "budget (2)", "costs"]);
  });

  it("lists nothing when every name still names the same tab", () => {
    const mine = doc(tab("m1", "Plan"), tab("t1", "Costs"));
    const merged = doc(tab("t1", " costs "), tab("m1", "PLAN"));
    expect(changedNames(mine, merged).size).toBe(0);
  });

  it("lists a name whose tab is gone", () => {
    expect([...changedNames(doc(tab("m1", "Plan"), tab("x", "Old")), doc(tab("m1", "Plan")))]).toEqual(["old"]);
  });
});

describe("splitKeptOps", () => {
  // The merge freed "Budget" for their tab t1 by renaming my m1 to "Budget (2)".
  const mine = doc(tab("m1", "Budget"), tab("m2", "My tab"), tab("p", "Plan"), tab("p2", "Plan2"), tab("q", "It's"));
  const merged = doc(tab("t1", "Budget"), tab("m1", "Budget (2)"), tab("m2", "My tab"), tab("p", "Plan"), tab("p2", "Plan 2"), tab("q", "It's"));

  it("replays everything when no name changed", () => {
    const ops = [set("=Budget!A1"), set("1")];
    expect(splitKeptOps(ops, mine, mine)).toEqual({ replay: ops, list: [] });
  });

  it("lists a formula naming a tab the merge renamed or gave to the other person's tab", () => {
    const a = set("=Budget!A1*2", 0, 0);
    const b = set("=budget!A1", 1, 0);
    const c = set("='BUDGET'!A1", 2, 0);
    const ok = set("='My tab'!A1+Plan!B2", 3, 0);
    const value = set("Budget!A1", 4, 0);
    const text = set('="Budget!A1"', 5, 0);
    expect(splitKeptOps([a, b, c, ok, value, text], mine, merged)).toEqual({ replay: [ok, value, text], list: [a, b, c] });
  });

  it("does not take a name for a prefix of another name", () => {
    // "Plan2" was renamed by the merge; "Plan" was not.
    const plan = set("=Plan!A1", 0, 0);
    const plan2 = set("=Plan2!A1", 1, 0);
    expect(splitKeptOps([plan, plan2], mine, merged)).toEqual({ replay: [plan], list: [plan2] });
  });

  it("reads doubled quotes inside a quoted name", () => {
    const m = doc(tab("q", "It's"), tab("m1", "Budget"));
    const after = doc(tab("q", "It's (2)"), tab("t9", "It's"), tab("m1", "Budget"));
    const op = set("='It''s'!A1", 0, 0);
    expect(splitKeptOps([op, set("=Budget!A1", 1, 0)], m, after).list).toEqual([op]);
  });

  it("lists every input of a set_range or set_all that holds such a formula, as one op", () => {
    const range: CellOp = { op: "set_range", tab: "m2", r: 0, c: 0, inputs: [["1", "=SUM(Budget[Net])"]] };
    const all: CellOp = { op: "set_all", tab: "m2", range: { r0: 0, c0: 3, r1: 2, c1: 3 }, input: "='Budget (2)'!A1" };
    const fine: CellOp = { op: "set_all", tab: "m2", range: { r0: 0, c0: 5, r1: 2, c1: 5 }, input: "=A1" };
    expect(splitKeptOps([range, all, fine], mine, merged)).toEqual({ replay: [fine], list: [range, all] });
  });

  it("lists what it is unsure about once any name changed", () => {
    const ind = set('=INDIRECT("Plan!A1")', 0, 0);
    const broken = set("='Plan!A1", 1, 0);
    expect(splitKeptOps([ind, broken], mine, merged)).toEqual({ replay: [], list: [ind, broken] });
    expect(splitKeptOps([ind, broken], mine, mine)).toEqual({ replay: [ind, broken], list: [] });
  });

  it("lists an op whose tab is not in the merged document", () => {
    const gone = set("1", 0, 0, "zz");
    const here = set("1", 0, 0, "m1");
    expect(splitKeptOps([gone, here], mine, merged)).toEqual({ replay: [here], list: [gone] });
  });

  it("lists a later copy, move or fill that reads a listed cell", () => {
    const listed = set("=Budget!A1", 2, 1); // m1!B3
    const copy: CellOp = { op: "copy", tab: "m1", src: { tab: "m1", range: { r0: 0, c0: 0, r1: 4, c1: 1 } }, dst: { r0: 0, c0: 5, r1: 4, c1: 6 }, mode: "all" };
    const move: CellOp = { op: "move", tab: "m1", src: { tab: "m1", range: { r0: 2, c0: 1, r1: 2, c1: 1 } }, dst: { r: 9, c: 9 } };
    const fill: CellOp = { op: "fill", tab: "m1", src: { r0: 2, c0: 1, r1: 2, c1: 1 }, dst: { r0: 3, c0: 1, r1: 8, c1: 1 }, series: false };
    const elsewhere: CellOp = { op: "copy", tab: "m1", src: { tab: "m2", range: { r0: 2, c0: 1, r1: 2, c1: 1 } }, dst: { r0: 0, c0: 7, r1: 0, c1: 7 }, mode: "all" };
    const before: CellOp = { op: "fill", tab: "m1", src: { r0: 2, c0: 1, r1: 2, c1: 1 }, dst: { r0: 3, c0: 2, r1: 3, c1: 2 }, series: false };
    expect(splitKeptOps([before, listed, copy, move, fill, elsewhere], mine, merged)).toEqual({
      replay: [before, elsewhere],
      list: [listed, copy, move, fill],
    });
  });

  it("lists a later op that reads a cell a listed op wrote", () => {
    // fill writes m1!B4:B9 and is listed; a copy from B5 must be listed too.
    const listed = set("=Budget!A1", 2, 1);
    const fill: CellOp = { op: "fill", tab: "m1", src: { r0: 2, c0: 1, r1: 2, c1: 1 }, dst: { r0: 3, c0: 1, r1: 8, c1: 1 }, series: false };
    const copy: CellOp = { op: "copy", tab: "m1", src: { tab: "m1", range: { r0: 4, c0: 1, r1: 4, c1: 1 } }, dst: { r0: 0, c0: 9, r1: 0, c1: 9 }, mode: "values" };
    expect(splitKeptOps([listed, fill, copy], mine, merged).list).toEqual([listed, fill, copy]);
  });

  it("resolves an op without a tab to the given tab", () => {
    const listed = set("=Budget!A1", 0, 0, null);
    const copy: CellOp = { op: "copy", tab: null, src: { tab: "m2", range: { r0: 0, c0: 0, r1: 0, c1: 0 } }, dst: { r0: 1, c0: 0, r1: 1, c1: 0 }, mode: "all" };
    expect(splitKeptOps([listed, copy], mine, merged, { tab: "m2" }).list).toEqual([listed, copy]);
    expect(splitKeptOps([listed, copy], mine, merged, { tab: "m1" }).list).toEqual([listed]);
  });

  it("does not change its inputs", () => {
    const ops = [set("=Budget!A1")];
    const snapshot = JSON.stringify([ops, mine, merged]);
    splitKeptOps(ops, mine, merged);
    expect(JSON.stringify([ops, mine, merged])).toBe(snapshot);
  });
});
