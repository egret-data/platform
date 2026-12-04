import { describe, expect, it } from "vitest";
import type { DbtLineageNodeDto } from "@/api/generated/model";
import { resolveLineageFile } from "../lineageTarget";

const node = (over: Partial<DbtLineageNodeDto>): DbtLineageNodeDto => ({
  unique_id: "model.shop.orders",
  name: "orders",
  resource_type: "model",
  ...over,
});
const files = new Set(["models/marts/orders.sql", "models/staging/stg_orders.sql", "seeds/orders.csv", "a/x.sql", "b/x.sql"]);

describe("resolveLineageFile", () => {
  it("uses original_file_path when the server fills it, even if the tree has not listed it", () => {
    expect(resolveLineageFile(node({ original_file_path: "models/other/orders.sql" }), files)).toBe("models/other/orders.sql");
  });
  it("falls back to path, which may lack the models/ prefix", () => {
    expect(resolveLineageFile(node({ original_file_path: null, path: "marts/orders.sql" }), files)).toBe("models/marts/orders.sql");
    expect(resolveLineageFile(node({ path: "models/marts/orders.sql" }), files)).toBe("models/marts/orders.sql");
  });
  it("then to the one file named after the node", () => {
    expect(resolveLineageFile(node({ name: "stg_orders" }), files)).toBe("models/staging/stg_orders.sql");
  });
  it("gives up rather than guess when two files fit, or the node has no file", () => {
    expect(resolveLineageFile(node({ name: "x" }), files)).toBeNull();
    expect(resolveLineageFile(node({ path: "x.sql" }), files)).toBeNull();
    expect(resolveLineageFile(node({ name: "raw.orders", resource_type: "source" }), files)).toBeNull();
    // `orders` matches both orders.sql and orders.csv by name: ambiguous.
    expect(resolveLineageFile(node({}), files)).toBeNull();
  });
});
