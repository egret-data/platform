import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { StudioRuns } from "../studio/useStudioRuns";
import { UpstreamNotBuilt } from "../studio/UpstreamNotBuilt";

let held = ["dbt:read", "dbt:develop"];
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => (p: string | undefined) => p === undefined || held.includes(p) }));

afterEach(cleanup);

const runs = (over: Partial<StudioRuns> = {}) =>
  ({ upstream: null, upstreamRow: null, buildingUpstream: false, buildUpstream: vi.fn(async () => true), ...over }) as unknown as StudioRuns;

describe("UpstreamNotBuilt", () => {
  it("locks Build upstream and says why without dbt:develop", () => {
    held = ["dbt:read"];
    const r = runs();
    render(<UpstreamNotBuilt runs={r} missing={["stg_orders"]} buildSelect="+stg_orders" />);
    expect(screen.getByRole("button", { name: "Build upstream" })).toBeDisabled();
    expect(screen.getByTestId("upstream-forbidden")).toHaveTextContent("dbt:develop");
  });

  it("starts the build with the missing models when allowed", async () => {
    held = ["dbt:read", "dbt:develop"];
    const r = runs();
    render(<UpstreamNotBuilt runs={r} missing={["a", "b"]} buildSelect="+a +b" />);
    expect(screen.queryByTestId("upstream-forbidden")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Build upstream" }));
    expect(r.buildUpstream).toHaveBeenCalledWith(["a", "b"]);
  });
});
