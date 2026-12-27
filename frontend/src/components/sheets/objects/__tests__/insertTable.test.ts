import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import type { WorkbookDoc } from "@/api/generated/model";
import { CELLS_MOVED_TEXT, CHANGED_ELSEWHERE_TEXT, CONNECTION_LOST_TEXT, INSERT_SQL_FORBIDDEN_TEXT, LayoutMoved, NOT_SENT_TEXT, NotSent, objectRefusal } from "../../grid/sheet/sheetOpsErrors";
import { SOURCE, sheetDoc, table } from "../../grid/__tests__/fakeObjectsServer";
import { insertTableChoice } from "../insertChoice";
import { buildInsert } from "../insertTable";

describe("buildInsert", () => {
  it("is one op with the anchor, 15 rows and a width the server decides", () => {
    expect(buildInsert(sheetDoc(), { host: "s1", at: { r: 4, c: 2 } }, SOURCE, "orders")).toEqual({
      op: "object_insert",
      tab: "s1",
      object: { type: "table", id: "o1", name: "orders", anchor: { r: 4, c: 2 }, size: { rows: 15, cols: 1 }, fill_sheet: false, source: SOURCE },
      auto_cols: true,
    });
  });

  it.each([
    ["a sheet's name", sheetDoc(), "plan", "plan (2)", "o1"],
    ["a table's name", sheetDoc([table()]), "ORDERS", "ORDERS (2)", "o2"],
    ["an id that is a sheet's key", { schema: 2, tabs: [{ key: "o1", name: "A", kind: "sheet" }] } as WorkbookDoc, "x", "x", "o2"],
  ])("%s is not used twice", (_what, doc, name, given, id) => {
    expect(buildInsert(doc, { host: "s1", at: { r: 0, c: 0 } }, SOURCE, name).object).toMatchObject({ name: given, id });
  });

  it.each([[79, 15], [83, 15], [84, 14], [96, 2], [97, 1], [99, 1]])("at row index %i of 100 it shows %i rows, never none", (r, rows) => {
    expect(buildInsert(sheetDoc(), { host: "s1", at: { r, c: 0 }, maxRows: 100 }, SOURCE, "x").object).toMatchObject({ size: { rows } });
  });

  it("a table that is its whole sheet carries the sheet's name", () => {
    expect(buildInsert(sheetDoc(), { host: "s1", at: { r: 0, c: 0 }, fill: true }, SOURCE, "Plan").object).toMatchObject({ name: "Plan", fill_sheet: true });
  });
});

describe("why a table was not added", () => {
  const say = (error: unknown, sql = false) => objectRefusal(error, { control: "Lan is editing this workbook.", sql, fallback: "The table was not added." });
  const api = (status: number, code: string, message: string, more: object = {}) => new ApiError(status, message, code, { error: message, code, ...more });

  it("filled cells or another table in the way: the server's own sentence", () => {
    const reason = 'That would overlap the table "Items" (A1:F17). Move the table or pick another place.';
    expect(say(api(409, "object_overlap", reason, { details: { index: 0, object: "o2", reason } }))).toMatchObject({ text: reason, forbidden: null, unsure: false, stale: false });
  });
  it("past the edge of the sheet: the reason without \"Change 1\"", () => {
    expect(say(api(400, "invalid_op", "bad", { details: { index: 0, reason: "the table does not fit on the sheet" } })).text).toBe("the table does not fit on the sheet.");
  });
  it("SQL without the right to run queries", () => {
    expect(say(api(403, "forbidden", "forbidden"), true).text).toBe(INSERT_SQL_FORBIDDEN_TEXT);
    expect(say(api(403, "forbidden", "forbidden"), false).text).not.toBe(INSERT_SQL_FORBIDDEN_TEXT);
  });
  it("a source the person may not read is named, also for SQL", () => {
    expect(say(api(403, "source_forbidden", "no", { object: "iceberg.sales.orders" }), true).forbidden).toBe("iceberg.sales.orders");
  });
  it.each(["edit_locked", "edit_lost"])("somebody else has the edit control (%s): its own sentence, not the server's", code => {
    expect(say(api(409, code, "raw"))).toMatchObject({ text: "Lan is editing this workbook.", unsure: false, stale: false });
  });
  it("another write got there first: the workbook is to be read again", () => {
    expect(say(api(409, "version_conflict", "changed"))).toMatchObject({ text: CHANGED_ELSEWHERE_TEXT, stale: true, unsure: false });
  });
  it("no answer: it may have happened", () => {
    expect(say(new TypeError("Failed to fetch"))).toMatchObject({ text: CONNECTION_LOST_TEXT, unsure: true });
    expect(say(api(502, "bad_gateway", "Bad Gateway")).unsure).toBe(true);
  });
  it("it was never sent", () => {
    expect(say(new NotSent())).toMatchObject({ text: NOT_SENT_TEXT, unsure: false });
    expect(say(new LayoutMoved())).toMatchObject({ text: CELLS_MOVED_TEXT, unsure: false });
  });
});

describe("what Insert offers", () => {
  it("on a sheet of cells: a connected table, whatever the tab limit says", () => {
    expect(insertTableChoice(null, "full")).toEqual({ label: "Connected table…", note: null, why: null });
  });
  it("on a filled sheet: a new sheet, with the reason; off when no sheet can be added", () => {
    expect(insertTableChoice({ name: "Orders" }, null)).toEqual({ label: "Connected table on a new sheet…", note: "“Orders” fills this sheet", why: null });
    expect(insertTableChoice({ name: "Orders" }, "full").why).toBe("full");
  });
});
