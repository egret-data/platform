import { describe, expect, it } from "vitest";
import { isModelPath, modelNameFromPath, refFor, selectorFor } from "../modelRef";

describe("modelRef", () => {
  it("names a model from its file, at any depth", () => {
    expect(modelNameFromPath("models/staging/stg_orders.sql")).toBe("stg_orders");
    expect(modelNameFromPath("models/schema.yml")).toBeNull();
  });
  it("builds a ref only for a SQL file under models/", () => {
    expect(refFor("models/marts/orders.sql")).toBe("{{ ref('orders') }}");
    expect(refFor("analyses/x.sql")).toBeNull();
    expect(refFor("macros/m.sql")).toBeNull();
    expect(isModelPath("dbt/models/a.sql")).toBe(true);
    expect(isModelPath("mymodels/a.sql")).toBe(false);
  });
  it("builds the Build ▾ selectors", () => {
    const p = "models/orders.sql";
    expect(selectorFor("this", p)).toBe("orders");
    expect(selectorFor("upstream", p)).toBe("+orders");
    expect(selectorFor("downstream", p)).toBe("orders+");
    expect(selectorFor("all", p)).toBeUndefined();
    expect(selectorFor("this", "models/schema.yml")).toBeUndefined();
    expect(selectorFor("this", null)).toBeUndefined();
  });
});
