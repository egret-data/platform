import { describe, expect, it } from "vitest";
import type { ViewColumn } from "../../../doc/docOps";
import type { Cell } from "../../../grid/source/CellSource";
import { EMPTY_KEY_TEXT, findRow, keyChoices, keyProblem, rowAnchor, rowMatcher, rowPlace, rowValues, type LoadedRows } from "../rowKey";
import { thread } from "./fixtures";

const col = (id: string, index: number, over: Partial<ViewColumn> = {}): ViewColumn => ({ id, title: id, label: null, hidden: false, width: 100, widthStored: false, format: undefined, type: "s", masked: false, index, calc: false, formula: null, error: null, ...over });
const n = (v: string): Cell => ({ t: "n", v });
const s = (v: string): Cell => ({ t: "s", v });
const rows = (cells: Record<number, Cell[]>): LoadedRows => ({ peek: (r, c) => cells[r]?.[c], loadedRows: () => Object.keys(cells).map(Number) });
const on = (columns: string[], values: string[], row: number | null = null) => thread({ place: { kind: "table_row", tab: "o1", r: null, c: null, row, key: { columns, values } } });

const COLS = [col("id", 0, { type: "n" }), col("region", 1), col("paid", 2, { type: "b" })];
const DATA = rows({ 5: [n("7"), s("Hà Nội"), { t: "b", v: true }], 6: [n("8"), s("Huế"), { t: "b", v: true }], 7: [n("7"), s("Huế"), { t: "null" }], 8: [{ t: "null" }, s("Huế"), { t: "null" }] });

describe("the row of a thread is found by its key among the rows read", () => {
  it("one column, two columns, and a key chosen before the present one", () => {
    const one = on(["region"], ["Hà Nội"]);
    const two = on(["id", "region"], ["7", "Huế"]);
    const swapped = on(["region", "id"], ["Huế", "8"]);
    const at = rowMatcher([one, two, swapped], COLS, DATA);
    expect([5, 6, 7, 8, 99].map(r => at(r))).toEqual([[one], [swapped], [two], [], []]);
  });

  it("values are not joined into one text: ['a,b','c'] is not ['a','b,c']", () => {
    const columns = [col("x", 0), col("y", 1)];
    const data = rows({ 0: [s("a,b"), s("c")], 1: [s("a"), s("b,c")] });
    const at = rowMatcher([on(["x", "y"], ["a", "b,c"])], columns, data);
    expect(at(0)).toEqual([]);
    expect(at(1)).toHaveLength(1);
  });

  it("reads the source's own column, whatever order the document shows", () => {
    expect(rowMatcher([on(["id"], ["8"])], [COLS[1]!, COLS[2]!, COLS[0]!], DATA)(6)).toHaveLength(1);
  });

  it("a thread whose key column the table no longer has marks nothing", () => {
    expect(rowMatcher([on(["gone"], ["7"])], COLS, DATA)(5)).toEqual([]);
  });

  it("the loaded row wins over the number the server gave; without either there is none", () => {
    expect(findRow(on(["id"], ["8"], 400), COLS, DATA)).toBe(6);
    expect(findRow(on(["id"], ["900"], 400), COLS, DATA)).toBe(400);
    expect(findRow(on(["id"], ["900"]), COLS, DATA)).toBeNull();
  });
});

describe("a new comment's key", () => {
  it("has the values in the key's order, and no column", () => {
    const values = rowValues(DATA, COLS, 5)!;
    expect(rowAnchor("o1", "s1", ["region", "id"], values)).toEqual({ kind: "table_row", object: "o1", session: "s1", key: ["Hà Nội", "7"], column: null });
  });

  it("is not there while the row is loading", () => {
    expect(rowValues(DATA, COLS, 50)).toBeNull();
  });

  it("an empty value, one over 256 characters, a masked or a lost column cannot take a comment", () => {
    const at = (r: number) => rowValues(DATA, COLS, r)!;
    expect(keyProblem(["id"], COLS, at(5))).toBeNull();
    expect(keyProblem(["region", "id"], COLS, at(8))).toBe(EMPTY_KEY_TEXT);
    expect(keyProblem(["region"], COLS, { region: "é".repeat(256) })).toBeNull();
    expect(keyProblem(["region"], COLS, { region: "é".repeat(257) })).toMatch(/longer than 256/);
    expect(keyProblem(["region"], COLS, { region: "😀".repeat(256) })).toBeNull();
    expect(keyProblem(["id"], [col("id", 0, { type: "n", masked: true })], {})).toMatch(/masked/);
    expect(keyProblem(["gone"], COLS, at(5))).toMatch(/does not have any more/);
  });

  it("is named with the document's column names", () => {
    expect(rowPlace("Orders", [col("id", 0, { label: "Order no." }), COLS[1]!], { columns: ["id", "region"], values: ["7", "Huế"] })).toBe("Orders, Order no. 7, region Huế");
  });
});

describe("the columns offered for a row key", () => {
  const cols = [col("region", 0), col("total", 1, { type: "n" }), col("paid", 2, { type: "b" }), col("at", 3, { type: "ts" }), col("customer_id", 4, { type: "n" }), col("ssn_id", 5, { masked: true }), col("calc_id", 6, { calc: true }), col("uid", 7), col("order_id", 8, { type: "n", masked: null })];
  const row = (r: number, customer: string, order: string) => ({ [r]: [s("x"), n("1"), { t: "b", v: true } as Cell, { t: "ts", v: "" } as Cell, n(customer), s("***"), n("1"), s(`u${r}`), n(order)] });
  it("leaves out types that cannot be one, columns seen masked and calculated ones; suggests names and declared keys that do not repeat", () => {
    const data = rows({ ...row(0, "4", "1"), ...row(1, "4", "2") });
    expect(keyChoices(cols, data, new Set(["uid"])).map(c => [c.column.id, c.suggested])).toEqual([["uid", true], ["order_id", true], ["region", false], ["total", false], ["customer_id", false]]);
  });
});
