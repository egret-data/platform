import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { mapLegacyDbtPath, pipelinesPath, pipelinesPathAfterSwitch } from "@/lib/pipelinesRoutes";

describe("pipelinesPath", () => {
  it.each([
    ["acme", "", "/pipelines/acme"],
    ["acme", "runs/p1/r1", "/pipelines/acme/runs/p1/r1"],
  ])("%s + %s", (ws, rest, want) => expect(pipelinesPath(ws, rest)).toBe(want));
});

// Every route of the old `dbt/*` table (routes/dbt/DbtRoutes.tsx) plus the paths nobody served.
const DBT: [string, string | null][] = [
  ["", "projects"],
  ["new", "projects/new"],
  ["home", "home"],
  ["health", "health"],
  ["catalog", "catalog"],
  ["catalog/p1/model.x", "catalog/p1/model.x"],
  ["deploy", "deploy"],
  ["deploy/p1/deployments/d1", "deploy/p1/deployments/d1"],
  ["runs", "runs"],
  ["runs/p1/r1", "runs/p1/r1"],
  ["runs/p1/r1/docs", "runs/p1/r1/docs"],
  ["runs/p1/r1/results", "runs/p1/r1/results"],
  ["pipelines", ""],
  ["backfills/p1/b1", "backfills/p1/b1"],
  ["changes", "changes"],
  ["changes/p1/4", "changes/p1/4"],
  ["settings", "settings/projects"],
  ["p1", "projects/p1"],
  ["p1/runs/r1", "runs/p1/r1"],
  ["p1/runs/r1/docs", "runs/p1/r1/docs"],
  ["p1/runs/r1/results", "runs/p1/r1/results"],
  ["p1/pipelines/nightly", "p1/nightly"],
  ["p1/pipelines/nightly/edit", "p1/nightly/edit"],
  ["p1/docs", "projects/p1/docs"],
  ["p1/settings", "projects/p1/settings"],
  ["p1/studio", "projects/p1/studio"],
  // Nobody served these.
  ["p1/unknown", null],
  ["changes/p1", null],
  ["pipelines/x", null],
  ["settings/pools", null],
  ["p1/runs", null],
  ["p1/pipelines/nightly/extra/seg", null],
];

describe("mapLegacyDbtPath", () => {
  it.each(DBT)("dbt/%s -> %s", (rest, want) => expect(mapLegacyDbtPath(rest, "dbt")).toBe(want));
  it("dbt is the default prefix", () => expect(mapLegacyDbtPath("health")).toBe("health"));

  it.each([
    ["", ""],
    ["home", "home"],
    ["projects/p1", "projects/p1"],
    ["p1/nightly/edit", "p1/nightly/edit"],
    ["runs/p1/r1/docs", "runs/p1/r1/docs"],
  ])("pipelines/%s keeps its suffix", (rest, want) => expect(mapLegacyDbtPath(rest, "pipelines")).toBe(want));
});

describe("pipelinesPathAfterSwitch", () => {
  it.each([
    ["/pipelines/acme", "/pipelines/globex", true],
    ["/pipelines/acme/home", "/pipelines/globex/home", true],
    ["/pipelines/acme/projects", "/pipelines/globex/projects", true],
    ["/pipelines/acme/connections", "/pipelines/globex/connections", true],
    ["/pipelines/acme/settings/projects", "/pipelines/globex/settings/projects", true],
    // No such route in Pipelines (Pools is still under Explore settings).
    ["/pipelines/acme/settings/pools", "/pipelines/globex", false],
    ["/pipelines/acme/designs", "/pipelines/globex/designs", true],
    ["/pipelines/acme/designs/p1/orders-daily", "/pipelines/globex", false],
    ["/pipelines/acme/issues", "/pipelines/globex/issues", true],
    ["/pipelines/acme/issues/EG-9", "/pipelines/globex", false],
    ["/pipelines/acme/board", "/pipelines/globex/board", true],
    ["/pipelines/acme/milestones", "/pipelines/globex/milestones", true],
    ["/pipelines/acme/health/", "/pipelines/globex/health", true],
    ["/pipelines/acme/runs/p1/r1", "/pipelines/globex", false],
    ["/pipelines/acme/p1/nightly", "/pipelines/globex", false],
    ["/pipelines/acme/projects/p1", "/pipelines/globex", false],
    ["/pipelines/acme/changes/p1/4", "/pipelines/globex", false],
    ["/pipelines/acme/deploy/p1/deployments/d1", "/pipelines/globex", false],
  ])("%s -> %s (kept=%s)", (from, path, kept) => {
    expect(pipelinesPathAfterSwitch(from, "globex")).toEqual({ path, kept });
  });
});

describe("pipelinesPathAfterSwitch with the permissions held in the new workspace", () => {
  const from = "/pipelines/acme/connections";
  it.each([
    ["dataset:read", ["dbt:read", "dataset:read"], "/pipelines/globex/connections", true],
    ["query:run", ["dbt:read", "query:run"], "/pipelines/globex/connections", true],
    ["neither", ["dbt:read"], "/pipelines/globex", false],
    ["an empty list", [], "/pipelines/globex", false],
  ])("Connections with %s", (_n, held, path, kept) => {
    expect(pipelinesPathAfterSwitch(from, "globex", held)).toEqual({ path, kept });
  });
  it("keeps Connections when the permissions are unknown (an older server)", () => {
    expect(pipelinesPathAfterSwitch(from, "globex")).toEqual({ path: "/pipelines/globex/connections", kept: true });
  });
  it("does not gate the other pages", () => {
    expect(pipelinesPathAfterSwitch("/pipelines/acme/runs", "globex", [])).toEqual({ path: "/pipelines/globex/runs", kept: true });
  });
});

describe("pipelinesPathAfterSwitch against the real route table", () => {
  const src = readFileSync(resolve(__dirname, "../../routes/pipelines/PipelinesRoutes.tsx"), "utf8");
  const literal = [...src.matchAll(/<Route\s+path="([^"]+)"/g)]
    .map((m) => m[1])
    .filter((p) => !p.includes(":") && !p.includes("*") && p !== "projects/new");

  it("finds the static routes", () => expect(literal).toContain("health"));
  it.each(literal)("keeps %s across a switch (it is a real route)", (rest) => {
    expect(pipelinesPathAfterSwitch(`/pipelines/acme/${rest}`, "globex")).toEqual({
      path: `/pipelines/globex/${rest}`,
      kept: true,
    });
  });
});
