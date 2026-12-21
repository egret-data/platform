import { describe, expect, it } from "vitest";
import { catalogKindLabel } from "@/lib/catalogKinds";

describe("catalogKindLabel", () => {
  it("names each known catalog kind", () => {
    expect(catalogKindLabel("iceberg")).toBe("Iceberg");
    expect(catalogKindLabel("hive")).toBe("Hive");
    expect(catalogKindLabel("delta_lake")).toBe("Delta Lake");
    expect(catalogKindLabel("hudi")).toBe("Hudi");
    expect(catalogKindLabel("jdbc")).toBe("JDBC");
    expect(catalogKindLabel("elasticsearch")).toBe("Elasticsearch");
    expect(catalogKindLabel("tpch")).toBe("TPC-H");
    expect(catalogKindLabel("tpcds")).toBe("TPC-DS");
    expect(catalogKindLabel("generic")).toBe("Generic");
  });

  it("returns an unknown kind unchanged", () => {
    expect(catalogKindLabel("mongodb")).toBe("mongodb");
    expect(catalogKindLabel("")).toBe("");
  });
});
