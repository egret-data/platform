import { describe, expect, it } from "vitest";
import type { DbtManifestIndexDto } from "@/api/generated/model";
import { buildIndexView, findMacro, findRef, findSource, resolveDefinition, resolveIndexPath, sourceNameList, tablesOfSource } from "../manifestIndex";

const col = (name: string) => ({ name, data_type: "varchar", description: null });
const INDEX: DbtManifestIndexDto = {
  nodes: [
    { unique_id: "model.shop.orders", name: "orders", resource_type: "model", path: "marts/orders.sql", schema: "dbt_a", columns: [col("id"), col("total")] },
    { unique_id: "seed.shop.countries", name: "countries", resource_type: "seed", path: "countries.csv", schema: "dbt_a", columns: [] },
    { unique_id: "snapshot.shop.snap", name: "snap", resource_type: "snapshot", path: null, schema: null, columns: [] },
    { unique_id: "source.shop.raw.orders", name: "orders", resource_type: "source", path: "models/sources.yml", schema: "raw", columns: [col("order_id")] },
    { unique_id: "source.shop.raw.customers", name: "customers", resource_type: "source", path: "models/sources.yml", schema: "raw", columns: [] },
    { unique_id: "source.shop.crm.accounts", name: "accounts", resource_type: "source", path: null, schema: "crm", columns: [] },
    { unique_id: "test.shop.not_null", name: "not_null", resource_type: "test", path: null, schema: null, columns: [] },
  ],
  macros: [
    { name: "cents", package: "shop", path: "macros/cents.sql", arguments: ["amount"] },
    { name: "star", package: "dbt_utils", path: "dbt_packages/dbt_utils/macros/star.sql", arguments: ["from", "except"] },
    { name: "run_query", package: "dbt", path: null, arguments: ["sql"] },
    { name: "abc", package: "egret", path: null, arguments: [] },
  ],
};
const view = buildIndexView(INDEX);

describe("buildIndexView", () => {
  it("ref() offers models, seeds and snapshots only", () => {
    expect(view.refs.map((r) => r.name)).toEqual(["countries", "orders", "snap"]);
  });
  it("sources split into two levels from the unique id", () => {
    expect(sourceNameList(view).sort()).toEqual(["crm", "raw"]);
    expect(tablesOfSource(view, "raw").map((t) => t.table)).toEqual(["customers", "orders"]);
    expect(tablesOfSource(view, "nope")).toEqual([]);
  });
  it("falls back to a dotted name when the unique id is odd", () => {
    const v = buildIndexView({ nodes: [{ unique_id: "x", name: "raw.t", resource_type: "source", path: null, schema: null, columns: [] }], macros: [] });
    expect(v.sources).toMatchObject([{ source: "raw", table: "t" }]);
  });
  it("project macros come first, then packages, then built-ins", () => {
    expect(view.macros.map((m) => m.name)).toEqual(["cents", "star", "abc", "run_query"]);
    expect(view.macros.map((m) => m.rank)).toEqual([0, 1, 2, 2]);
  });
  it("keeps columns for the node, and finds by name", () => {
    expect(findRef(view, "orders", null)?.columns.map((c) => c.name)).toEqual(["id", "total"]);
    expect(findRef(view, "orders", "other")).toBeNull();
    expect(findSource(view, "raw", "orders")?.columns).toHaveLength(1);
    expect(findMacro(view, "star", "dbt_utils")?.arguments).toEqual(["from", "except"]);
  });
});

describe("resolveIndexPath", () => {
  const files = new Set(["models/marts/orders.sql", "models/sources.yml", "macros/cents.sql", "a/x.sql", "b/x.sql"]);
  it("exact, suffix, ambiguous, missing, null", () => {
    expect(resolveIndexPath("macros/cents.sql", files)).toBe("macros/cents.sql");
    expect(resolveIndexPath("marts/orders.sql", files)).toBe("models/marts/orders.sql");
    expect(resolveIndexPath("x.sql", files)).toBeNull();
    expect(resolveIndexPath("nope.sql", files)).toBeNull();
    expect(resolveIndexPath(null, files)).toBeNull();
  });
});

describe("resolveDefinition", () => {
  const files = new Set(["models/marts/orders.sql", "models/sources.yml", "macros/cents.sql"]);
  it("opens the node's file", () => {
    expect(resolveDefinition(view, { kind: "ref", name: "orders", package: null }, files)).toEqual({ ok: true, path: "models/marts/orders.sql" });
    expect(resolveDefinition(view, { kind: "source", source: "raw", table: "orders" }, files)).toEqual({ ok: true, path: "models/sources.yml" });
    expect(resolveDefinition(view, { kind: "macro", name: "cents", package: null }, files)).toEqual({ ok: true, path: "macros/cents.sql" });
  });
  it("says so when the node has no path", () => {
    const r = resolveDefinition(view, { kind: "ref", name: "snap", package: null }, files);
    expect(r).toEqual({ ok: false, message: "ref('snap') has no file in this repository to open." });
    expect(resolveDefinition(view, { kind: "macro", name: "run_query", package: "dbt" }, files)).toMatchObject({ ok: false });
  });
  it("says so when the name is unknown, or there is no manifest", () => {
    expect(resolveDefinition(view, { kind: "ref", name: "ghost", package: null }, files)).toMatchObject({ ok: false, message: expect.stringContaining("not in the manifest") });
    expect(resolveDefinition(null, { kind: "ref", name: "orders", package: null }, files)).toMatchObject({ ok: false });
  });
});

describe("a package's file is never the project's file of the same relative path", () => {
  const files = new Set(["macros/utils.sql", "dbt_packages/dbt_utils/macros/utils.sql", "dbt_packages/other/macros/utils.sql", "models/a.sql"]);
  const idx: DbtManifestIndexDto = {
    nodes: [
      { unique_id: "model.shop.a", name: "a", resource_type: "model", path: "a.sql", schema: null, columns: [] },
      { unique_id: "model.shop.b", name: "b", resource_type: "model", path: "b.sql", schema: null, columns: [] },
    ],
    macros: [
      { name: "mine", package: "shop", path: "macros/utils.sql", arguments: [] },
      { name: "theirs", package: "dbt_utils", path: "macros/utils.sql", arguments: [] },
      { name: "gone", package: "missing_pkg", path: "macros/utils.sql", arguments: [] },
    ],
  };
  const v = buildIndexView(idx);

  it("a package macro opens dbt_packages/<package>/<path>, the project's own opens the project file", () => {
    expect(resolveDefinition(v, { kind: "macro", name: "theirs", package: null }, files)).toEqual({ ok: true, path: "dbt_packages/dbt_utils/macros/utils.sql" });
    expect(resolveDefinition(v, { kind: "macro", name: "mine", package: null }, files)).toEqual({ ok: true, path: "macros/utils.sql" });
  });

  it("a package that is not installed says there is no file, rather than opening the project's", () => {
    const r = resolveDefinition(v, { kind: "macro", name: "gone", package: null }, files);
    expect(r).toEqual({ ok: false, message: "gone has no file in this repository to open." });
  });

  it("resolveIndexPath takes the package into account: exact, already-prefixed and unique-suffix paths", () => {
    expect(resolveIndexPath("macros/utils.sql", files, "other")).toBe("dbt_packages/other/macros/utils.sql");
    expect(resolveIndexPath("dbt_packages/other/macros/utils.sql", files, "other")).toBe("dbt_packages/other/macros/utils.sql");
    expect(resolveIndexPath("macros/utils.sql", files, "nope")).toBeNull();
    expect(resolveIndexPath("macros/utils.sql", files)).toBe("macros/utils.sql");
  });
});

describe("source names", () => {
  const node = (unique_id: string, name: string) => ({ unique_id, name, resource_type: "source", path: null, schema: null, columns: [] });
  it("keeps a dot that belongs to the source or the table name", () => {
    const v = buildIndexView({ nodes: [node("source.shop.raw.v1.orders", "orders"), node("source.shop.raw.daily.2024", "daily.2024")], macros: [] });
    expect(v.sources.map((s) => [s.source, s.table])).toEqual([
      ["raw", "daily.2024"],
      ["raw.v1", "orders"],
    ]);
  });
  it("still splits the plain shape, and records the package", () => {
    const v = buildIndexView({ nodes: [node("source.shop.raw.orders", "orders")], macros: [] });
    expect(v.sources).toMatchObject([{ package: "shop", source: "raw", table: "orders" }]);
  });
});
