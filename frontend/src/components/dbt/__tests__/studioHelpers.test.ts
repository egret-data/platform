import { describe, expect, it } from "vitest";
import { durationText } from "@/components/dbt/studio/ConsolePanel";
import { validateBranchName } from "@/components/dbt/studio/GitPanel";
import { layoutLineage, NODE_W } from "@/components/dbt/studio/lineageLayout";
import { clampLimit, DEFAULT_LIMIT, MAX_LIMIT } from "@/components/dbt/studio/useStudioRuns";

describe("clampLimit", () => {
  it("keeps the preview limit within 1..10000 and falls back to 500", () => {
    expect(clampLimit(500)).toBe(500);
    expect(clampLimit(0)).toBe(1);
    expect(clampLimit(99999)).toBe(MAX_LIMIT);
    expect(clampLimit(12.9)).toBe(12);
    expect(clampLimit(Number.NaN)).toBe(DEFAULT_LIMIT);
  });
});

describe("durationText", () => {
  it("reads seconds, then minutes", () => {
    expect(durationText("2026-12-04T08:00:00Z", "2026-12-04T08:00:42Z")).toBe("42s");
    expect(durationText("2026-12-04T08:00:00Z", "2026-12-04T08:02:05Z")).toBe("2m 5s");
    expect(durationText("nope")).toBe("");
  });
});

describe("validateBranchName", () => {
  it("accepts a normal branch and refuses blanks and spaces", () => {
    expect(validateBranchName("feature/orders")).toBeNull();
    expect(validateBranchName("")).not.toBeNull();
    expect(validateBranchName("my branch")).not.toBeNull();
  });
});

describe("layoutLineage", () => {
  it("places upstream left of downstream and keeps every edge", () => {
    const nodes = ["a", "b", "c"].map((n) => ({ unique_id: n, name: n, resource_type: "model" }));
    const out = layoutLineage({ nodes, edges: [{ from: "a", to: "b" }, { from: "b", to: "c" }] });
    const x = (id: string) => out.nodes.find((n) => n.id === id)!.x;
    expect(x("a")).toBeLessThan(x("b"));
    expect(x("b")).toBeLessThan(x("c"));
    expect(x("b") - x("a")).toBeGreaterThanOrEqual(NODE_W);
    expect(out.edges).toHaveLength(2);
  });
});
