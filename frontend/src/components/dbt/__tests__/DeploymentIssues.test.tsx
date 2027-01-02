import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { frontRollout } from "@/routes/dbt/deploy/rollout/__tests__/fakeRollout";
import { settle as elapse } from "@/test/settle";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const READ = ["dbt:read", "dbt:environment:read", "dbt:release:read"];
const PLANNER = [...READ, "dbt:plan:read"];
const TITLE = "Issues in this deployment";
const READING = "Egret is reading what these releases contain.";
const SLOW = "Still reading. Egret looks again every minute.";
const NONE = "This deployment neither delivers nor takes back an issue.";

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  setVisibility("visible");
});

const ref = (number: number, title: string, state = "open") => ({
  number,
  key: `EG-${number}`,
  title,
  state,
  close_reason: state === "closed" ? "completed" : null,
  status: "todo",
});
const answer = (over: Record<string, unknown> = {}) => ({
  status: 200,
  body: { state: "ready", same_release: false, brings: [], takes_back: [], truncated: false, ...over },
});
const both = () => answer({ brings: [ref(3, "Orders by day", "closed")], takes_back: [ref(5, "Rename account")] });

function open(status: string, reply?: { status: number; body: unknown }, permissions = PLANNER) {
  server = new FakeDbtServer({ permissions });
  server.deployments.push({
    id: "dep1",
    environment_id: "env1",
    release_id: "rel2",
    from_release_id: "rel1",
    kind: "promote",
    status,
    note: null,
    required_approvals: 0,
    updated_at: "2026-12-06T07:00:00Z",
  });
  if (reply) server.deploymentIssues.dep1 = reply;
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  frontRollout(server, (name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/pipelines/${WS}/deploy/${PROJECT}/deployments/dep1`]}>
          <Routes>
            <Route
              path="/pipelines/:workspace/*"
              element={
                <RequireFeature feature="dbt">
                  <PipelinesRoutes />
                </RequireFeature>
              }
            />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const asked = () => server.calls.filter((c) => c.path.endsWith("/deployments/dep1/issues")).length;
const section = async () => within(await screen.findByRole("region", { name: TITLE }, LONG));
function setVisibility(state: "visible" | "hidden") {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
  document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
}
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

describe("issues in a deployment", () => {
  it.each([
    ["active", "Delivered", "Taken back"],
    ["superseded", "Delivered", "Taken back"],
    ["pending_approval", "Will deliver", "Will take back"],
    ["approved", "Will deliver", "Will take back"],
    ["deploying", "Will deliver", "Will take back"],
    ["failed", "Would have delivered", "Would have taken back"],
    ["rejected", "Would have delivered", "Would have taken back"],
    ["cancelled", "Would have delivered", "Would have taken back"],
  ])("words the lists of a %s deployment", async (status, brings, takesBack) => {
    open(status, both());
    const s = await section();
    expect(s.getAllByRole("heading", { level: 3 }).map((h) => h.textContent)).toEqual([brings, takesBack]);
    const delivered = within(s.getByRole("list", { name: brings }));
    expect(delivered.getByRole("img", { name: "Closed" })).toBeTruthy();
    expect(delivered.getByRole("link").textContent).toBe("Orders by day EG-3");
    expect(delivered.getByRole("link").getAttribute("href")).toBe(`/pipelines/${WS}/issues/EG-3`);
    const back = within(s.getByRole("list", { name: takesBack }));
    expect(back.getByRole("img", { name: "Open" })).toBeTruthy();
    expect(back.getByRole("link").textContent).toBe("Rename account EG-5");
    expect(s.queryByText("Only the first 100 are shown.")).toBeNull();
  });

  it("comes after Release, and shows only the list that has something", async () => {
    open("active", answer({ takes_back: [ref(5, "Rename account")] }));
    const s = await section();
    expect(s.getAllByRole("heading", { level: 3 }).map((h) => h.textContent)).toEqual(["Taken back"]);
    const titles = screen.getAllByRole("heading", { level: 2 }).map((h) => h.textContent);
    expect(titles.indexOf(TITLE)).toBe(titles.indexOf("Release") + 1);
  });

  it.each([
    [answer(), NONE],
    [answer({ same_release: true }), "This deployment runs the same release again, so it delivers no new change."],
    [answer({ state: "unavailable" }), "Egret could not read what these releases contain."],
    [answer({ brings: [ref(1, "a")], truncated: true }), "Only the first 100 are shown."],
  ])("says %#", async (reply, text) => {
    open("active", reply);
    expect((await section()).getByText(text)).toBeTruthy();
  });

  it.each([
    ["without dbt:plan:read", READ, both(), 0],
    ["on a 404", PLANNER, undefined, 1],
    ["on a 501", PLANNER, { status: 501, body: { error: "off", code: "dbt_not_configured" } }, 1],
    ["on a 403", PLANNER, { status: 403, body: { error: "no", code: "forbidden" } }, 1],
  ])("has no section %s", async (_, permissions, reply, requests) => {
    open("active", reply, permissions);
    await screen.findByText("Timeline", undefined, LONG);
    await elapse(50);
    expect(screen.queryByText(TITLE)).toBeNull();
    expect(asked()).toBe(requests);
  });

  it("keeps an error inside the section and asks again on Retry", async () => {
    open("active", { status: 500, body: { error: "the store is down" } });
    const s = await section();
    expect(s.getByRole("alert").textContent).toContain("Something went wrong on the server.");
    expect(screen.getByText("Timeline")).toBeTruthy();
    server.deploymentIssues.dep1 = both();
    await userEvent.click(s.getByRole("button", { name: "Retry" }));
    expect(await s.findByRole("list", { name: "Delivered" }, LONG)).toBeTruthy();
  });

  async function pending() {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const page = open("active", answer({ state: "pending" }));
    expect((await section()).getByText(READING)).toBeTruthy();
    expect(asked()).toBe(1);
    return page;
  }

  it("asks again every 15 seconds while pending, and stops once ready", async () => {
    await pending();
    await pass(15_100);
    expect(asked()).toBe(2);
    server.deploymentIssues.dep1 = both();
    await pass(15_100);
    expect(asked()).toBe(3);
    expect((await section()).getByRole("list", { name: "Delivered" })).toBeTruthy();
    await pass(60_000);
    expect(asked()).toBe(3);
  });

  it("asks only once a minute after ten minutes, until it is ready", async () => {
    await pending();
    await pass(9 * 60_000);
    expect(screen.queryByText(SLOW)).toBeNull();
    await pass(61_000);
    expect((await section()).getByText(SLOW)).toBeTruthy();
    expect(screen.queryByText(READING)).toBeNull();
    const before = asked();
    expect(before).toBeLessThanOrEqual(41);
    await pass(5 * 60_000 + 100);
    expect(asked() - before).toBeGreaterThanOrEqual(4);
    expect(asked() - before).toBeLessThanOrEqual(5);
    act(() => setVisibility("hidden"));
    const hidden = asked();
    await pass(3 * 60_000);
    expect(asked()).toBe(hidden);
    act(() => setVisibility("visible"));
    server.deploymentIssues.dep1 = both();
    await pass(60_100);
    expect((await section()).getByRole("list", { name: "Delivered" })).toBeTruthy();
    const done = asked();
    await pass(3 * 60_000);
    expect(asked()).toBe(done);
  });

  it.each([403, 404, 501])("stops asking once the answer is %i", async (status) => {
    await pending();
    server.deploymentIssues.dep1 = { status, body: { error: "no longer", code: "x" } };
    await pass(15_100);
    expect(asked()).toBe(2);
    expect(screen.queryByText(TITLE)).toBeNull();
    await pass(3 * 60_000);
    expect(asked()).toBe(2);
  });

  it("does not ask while the page is hidden", async () => {
    await pending();
    act(() => setVisibility("hidden"));
    await pass(60_000);
    expect(asked()).toBe(1);
    act(() => setVisibility("visible"));
    await pass(15_100);
    expect(asked()).toBeGreaterThan(1);
  });

  it("does not ask once the page is left", async () => {
    const page = await pending();
    page.unmount();
    await pass(60_000);
    expect(asked()).toBe(1);
  });
});
