import { describe, expect, it } from "vitest";
import type { DbtPipelineSpec, DbtPipelineTrigger } from "@/api/generated/model";
import { triggersText } from "./editorModel";

const assetTrigger = (trigger: Partial<Extract<DbtPipelineTrigger, { kind: "asset" }>> = {}): DbtPipelineTrigger => ({ kind: "asset", ...trigger });
const spec = (triggers: DbtPipelineTrigger[]): DbtPipelineSpec => ({ name: "demo", triggers, steps: [] });
const assetRow = (triggers: DbtPipelineTrigger[]) => triggersText(spec(triggers)).find((r) => r.label === "Asset trigger")!;

describe("triggersText", () => {
  it("shows a single-asset trigger as before", () => {
    const row = assetRow([assetTrigger({ asset: "marts.orders" })]);
    expect(row).toEqual({ label: "Asset trigger", value: "marts.orders, same partition" });
  });

  it("summarises all and any conditions with nested groups in parentheses", () => {
    expect(assetRow([assetTrigger({ condition: { any: [{ asset: "a" }, { asset: "b" }] } })]).value).toBe("any of: a, b");
    const nested = assetRow([assetTrigger({ condition: { all: [{ asset: "a" }, { any: [{ asset: "b" }, { asset: "c" }] }] } })]);
    expect(nested.value).toBe("all of: a, (any of: b, c)");
    expect(nested.title).toBeUndefined();
  });

  it("falls back to 'Asset trigger' when both asset and condition are missing", () => {
    for (const t of [assetTrigger(), assetTrigger({ asset: null, condition: null })]) {
      const row = assetRow([t]);
      expect(row.value).toBe("Asset trigger");
      expect(row.value).not.toContain("undefined");
    }
  });

  it("caps a 32-leaf condition at the first three leaves and puts the full text in the tooltip", () => {
    const assets = Array.from({ length: 32 }, (_, i) => `asset_${i}`);
    const row = assetRow([assetTrigger({ condition: { all: assets.map((asset) => ({ asset })) } })]);
    expect(row.value).toBe("all of: asset_0, asset_1, asset_2, +29 more");
    expect(row.title).toBe(`all of: ${assets.join(", ")}`);
  });
});
