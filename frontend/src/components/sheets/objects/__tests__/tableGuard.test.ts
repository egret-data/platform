import { describe, expect, it } from "vitest";
import type { TableObject } from "../../doc/objects";
import type { CellOp } from "../../grid/sheet/types";
import { underTable } from "../tableGuard";

const ORDERS: TableObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 5, cols: 3 }, source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" } };
const paste = (tab?: string): CellOp[] => [{ op: "set_range", r: 5, c: 2, inputs: [["a"]], ...(tab === undefined ? {} : { tab }) }];

describe("edits under a table", () => {
  it("only an edit of the table's own sheet reaches it, wherever another sheet is written", () => {
    expect(underTable(paste(), [ORDERS], "s1")).toMatch(/^That would overlap the table "Orders" \(B3:D9\)/);
    expect(underTable(paste("s1"), [ORDERS], "s1")).not.toBeNull();
    expect(underTable(paste("s2"), [ORDERS], "s1")).toBeNull();
  });
});
