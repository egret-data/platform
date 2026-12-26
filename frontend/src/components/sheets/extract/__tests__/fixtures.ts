import type { ExtractLink, ExtractPreview, ExtractReport, SheetColumnMeta } from "@/api/generated/model";
import type { TableObject } from "../../doc/objects";
import type { ApplyOpsResponse } from "../../grid/sheet/types";

export const table = (over: Partial<TableObject> = {}): TableObject => ({ type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 8, cols: 3 }, source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" }, ...over });
export const column = (id: string, over: Partial<SheetColumnMeta> = {}): SheetColumnMeta => ({ id, title: id, type: "s", key: false, masked: false, calc: false, formula: null, error: null, ...over });
export const preview = (over: Partial<ExtractPreview> = {}): ExtractPreview => ({ review: "rv1", rows: 1200, columns: 6, cells: 7206, max_cells: 100_000, range: { r0: 2, c0: 5, r1: 1202, c1: 10 }, masked: [], unknown: [], blocked_by: null, used_by: [], ...over });
export const link = (over: Partial<ExtractLink> = {}): ExtractLink => ({ id: "x1", object: "o1", range: { r0: 2, c0: 5, r1: 10, c1: 7 }, header: true, columns: ["order_id"], at: "2026-12-26T00:00:00Z", ...over });
export const reply = (extract: Partial<ExtractReport> = {}, over: Partial<ApplyOpsResponse> = {}): ApplyOpsResponse => ({ rev: 2, version: 2, changed: [], styles: [], inverse: [], rows: 100, cols: 26, reload: false, extract: { rows: 1200, columns: 6, skipped: [], long_numbers: 0, truncated: 0, ...extract }, ...over });
