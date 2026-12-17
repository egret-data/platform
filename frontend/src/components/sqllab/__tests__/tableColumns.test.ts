import { describe, it, expect } from "vitest";
import { columnsForRef, resolveTableQuery } from "@/components/sqllab/tableColumns";
import { emptySchemaIndex, type SchemaIndex } from "@/components/sqllab/schemaIndex";
import type { TableRef } from "@/components/sqllab/sqlAliases";

const refOf = (text: string): TableRef => ({ parts: text.split(".") });

const schemaWith = (tables: string[], columns: SchemaIndex["columnsByTable"] = {}): SchemaIndex => ({
  ...emptySchemaIndex(),
  tables,
  columnsByTable: columns,
});

describe("columnsForRef", () => {
  const schema = schemaWith(["tpch.tiny.orders"], {
    "tpch.tiny.orders": [{ name: "orderkey", type: "bigint" }],
  });

  it("matches the fully-qualified, schema and bare forms", () => {
    expect(columnsForRef(refOf("tpch.tiny.orders"), schema)?.[0].name).toBe("orderkey");
    expect(columnsForRef(refOf("tiny.orders"), schema)?.[0].name).toBe("orderkey");
    expect(columnsForRef(refOf("orders"), schema)?.[0].name).toBe("orderkey");
  });

  it("returns nothing for an unknown table", () => {
    expect(columnsForRef(refOf("missing"), schema)).toBeUndefined();
  });
});

describe("resolveTableQuery", () => {
  it("uses a catalog.schema.table reference as written, matching known casing", () => {
    const schema = schemaWith(["tpch.tiny.orders"]);
    expect(resolveTableQuery(refOf("TPCH.TINY.ORDERS"), schema, "trino"))
      .toEqual({ catalog: "tpch", schema: "tiny", table: "orders" });
    expect(resolveTableQuery(refOf("other.s.orders"), schema, "trino"))
      .toEqual({ catalog: "other", schema: "s", table: "orders" });
  });

  it("recovers the catalog for schema.table from the loaded table list", () => {
    const schema = schemaWith(["tpch.tiny.orders"]);
    expect(resolveTableQuery(refOf("tiny.orders"), schema, "trino"))
      .toEqual({ catalog: "tpch", schema: "tiny", table: "orders" });
    expect(resolveTableQuery(refOf("tiny.orders"), schemaWith([]), "trino")).toBeNull();
    expect(resolveTableQuery(refOf("tiny.orders"), schemaWith([]), "starrocks"))
      .toEqual({ catalog: "", schema: "tiny", table: "orders" });
  });

  it("resolves a bare table only when one catalog/schema matches", () => {
    expect(resolveTableQuery(refOf("orders"), schemaWith(["tpch.tiny.orders"]), "trino"))
      .toEqual({ catalog: "tpch", schema: "tiny", table: "orders" });
    expect(resolveTableQuery(refOf("orders"), schemaWith(["tpch.tiny.orders", "tpch.sf1.orders"]), "trino"))
      .toBeNull();
    expect(resolveTableQuery(refOf("orders"), schemaWith(["tpch.tiny.orders", "lake.tiny.orders"]), "trino"))
      .toBeNull();
    expect(resolveTableQuery(refOf("orders"), schemaWith([]), "trino")).toBeNull();
  });
});
