import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation, useNavigate } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import type { DbtRollout } from "@/api/generated/model";
import { deployment, environment, rollout, step, at } from "./fakeRollout";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => () => true }));

type Reply = { status: number; body: unknown };
let replies: { rollout: Reply; deployment: Reply; stop: boolean };
let calls: string[];

function open(over: Partial<DbtRollout> = {}, path = "deploy/p1/releases/rel-8", history: string[] = [], tweak: () => void = () => {}) {
  calls = [];
  replies = { rollout: { status: 200, body: rollout(over) }, deployment: { status: 200, body: deployment() }, stop: true };
  tweak();
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input instanceof Request ? input.url : input);
    calls.push(`${init?.method ?? "GET"} ${url}`);
    const reply = (r: Reply) => new Response(JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
    if (url.endsWith("/rollout")) return reply(replies.rollout);
    if (/\/releases\/rel-8$/.test(url)) {
      return reply({ status: 200, body: { id: "rel-8", label: "r8", sha: "7d20f5b".padEnd(40, "0"), created_at: at(0), created_by: "u-deployer", changelog: [{ sha: "x", subject: "Add the daily_sales pipeline #24\n\nbody", committed_at: at(0) }] } });
    }
    if (/\/releases(\?|$)/.test(url)) return reply({ status: 200, body: { items: [{ id: "rel-8", label: "r8", sha: "8".repeat(40) }, { id: "rel-7", label: "r7", sha: "7".repeat(40) }], next_cursor: null } });
    if (/\/deployments\/[^/?]+\/issues/.test(url)) return reply({ status: 404, body: { error: "none", code: "not_found" } });
    if (/\/deployments\/[^/?]+$/.test(url)) return reply(replies.deployment);
    if (/\/deployments\?/.test(url)) return reply({ status: 200, body: { items: [{ ...deployment(), id: "dep-9", release_id: "rel-9" }], next_cursor: null } });
    if (/\/tries\/t1$/.test(url)) return reply({ status: 200, body: { id: "t1", viewer_can: { stop: replies.stop } } });
    if (url.includes("workspaces") && !url.includes("/ws/")) return reply({ status: 200, body: [] });
    if (url.endsWith("/environments")) return reply({ status: 200, body: [] });
    if (/\/runs(\?|$)/.test(url)) return reply({ status: 200, body: { items: [] } });
    return reply({ status: 200, body: {} });
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function Where() {
    const location = useLocation();
    const navigate = useNavigate();
    return (
      <>
        <output data-testid="where">{location.pathname + location.search}</output>
        <button type="button" onClick={() => navigate(-1)}>
          browser back
        </button>
      </>
    );
  }
  const entries = [...history, `/pipelines/acme/${path}`];
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={entries} initialIndex={entries.length - 1}>
          <Where />
          <Routes>
            <Route path="/pipelines/:workspace/*" element={<PipelinesRoutes />} />
            <Route path="/inbox" element={<p>The inbox</p>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const card = (name: string) => screen.findByRole("region", { name }, LONG);
const where = () => screen.getByTestId("where").textContent;
const waiting = [step("checking", "done", 0, 11), step("pointing", "done", 11, 13), step("confirming", "running", 13, null, { done: 3, total: 4, waiting_for: ["daily_sales"] })];
const staging = environment({
  environment_id: "env-stg",
  environment_name: "staging",
  release_now: { id: "rel-8", label: "r8" },
  deployment: deployment({ id: "dep-s", environment_id: "env-stg", status: "active" }),
});

describe("the release page", () => {
  it("shows the header and production still waiting while staging is active", async () => {
    open({ environments: [staging, environment({ deployment: deployment({ steps: waiting }) })] });
    expect(await screen.findByRole("heading", { level: 1, name: "Release r8" }, LONG)).toBeTruthy();
    expect(await screen.findByText(/Add the daily_sales pipeline #24/, undefined, LONG)).toBeTruthy();
    const production = await card("production");
    expect(within(production).getByText(/If Airflow has not loaded r8 within 60 seconds, Egret puts r7 back/)).toBeTruthy();
    expect(within(production).getByText("3 of 4 DAGs loaded. Still waiting for daily_sales.")).toBeTruthy();
    expect(within(await card("staging")).getByText("Active")).toBeTruthy();
  });

  it("shows a failed staging beside an active production, with its sentence", async () => {
    const failed = deployment({ status: "failed", failure: { code: "not_confirmed", message: "x" }, steps: [step("confirming", "failed", 13, 73, { code: "not_confirmed" }), step("returning", "done", 73, 75)] });
    open({ environments: [environment({ environment_id: "env-stg", environment_name: "staging", confirmed: false, deployment: failed }), environment({ deployment: deployment({ status: "active" }) })] });
    const s = await card("staging");
    expect(within(s).getAllByText("Airflow did not load the release in time.")).toHaveLength(1);
    expect(within(s).getByText("Put r7 back")).toBeTruthy();
    expect(within(s).getByText("Airflow has not confirmed r7.")).toBeTruthy();
    expect(within(s).queryByText(/If Airflow has not loaded/)).toBeNull();
  });

  it("says clears when no release was there before", async () => {
    open({ environments: [environment({ release_now: null, deployment: deployment({ from_release_id: null, steps: waiting }) })] });
    expect(await screen.findByText(/Egret clears Airflow and marks/, undefined, LONG)).toBeTruthy();
  });

  it("draws three environments, one never deployed and running nothing", async () => {
    open({ environments: [staging, environment(), environment({ environment_id: "env-dev", environment_name: "dev", release_now: null, deployment: null, airflow: false })] });
    const dev = await card("dev");
    expect(within(dev).getByText("Not deployed")).toBeTruthy();
    expect(within(dev).getByText("Runs no release yet.")).toBeTruthy();
    expect(within(dev).getByRole("button", { name: "Deploy…" })).toBeTruthy();
    expect(screen.getAllByTestId(/^card-/)).toHaveLength(3);
  });

  it.each([
    ["older than this release", { id: "rel-7", label: "r7" }],
    ["newer than this release", { id: "rel-9", label: "r9" }],
  ])("says what runs when it is %s", async (_n, now) => {
    open({ environments: [environment({ release_now: now, deployment: null })] });
    expect(within(await card("production")).getByText(`Runs ${now.label} now.`)).toBeTruthy();
  });

  const wentBack = deployment({ status: "failed", steps: [step("confirming", "failed", 13, 73, { code: "not_confirmed" }), step("returning", "done", 73, 75)] });

  it("says what runs after a deployment went back", async () => {
    open({ environments: [environment({ deployment: wentBack })] });
    expect(within(await card("production")).getByText("Runs r7 now.")).toBeTruthy();
  });

  it("says after a failed first deployment that nothing runs", async () => {
    open({ environments: [environment({ release_now: null, deployment: wentBack })] });
    expect(within(await card("production")).getByText("Runs no release yet.")).toBeTruthy();
  });

  it.each([
    ["has failed and this release runs all the same", "failed" as const, { id: "rel-8", label: "r8" }],
    ["is still deploying", "deploying" as const, { id: "rel-7", label: "r7" }],
  ])("does not say what runs when the deployment %s", async (_n, status, now) => {
    open({ environments: [environment({ release_now: now, deployment: deployment({ status }) })] });
    expect(within(await card("production")).queryByText(/^Runs /)).toBeNull();
  });

  it("gives the DAG table short heads for a phone and keeps the full words for screen readers", async () => {
    open({ environments: [environment({ environment_name: "Production" })] });
    const table = await screen.findByRole("table", { name: "DAGs in this release" }, LONG);
    expect(within(table).getByRole("columnheader", { name: "Production" })).toBeTruthy();
    expect(within(table).getByRole("columnheader", { name: "Change from r7" })).toBeTruthy();
    expect(within(table).getByText("Prod.").getAttribute("aria-hidden")).toBe("true");
    expect(within(table).getByText("Change").getAttribute("aria-hidden")).toBe("true");
    expect(within(table).getByText("Waiting").className).toContain("sr-only");
  });

  it("offers Stop the try only to who may", async () => {
    const tryRef = { id: "t1", dag_id: "daily_sales", commit: "a", started_by: { id: "u", display_name: "Linh Tran" }, since: at(0) };
    open({ environments: [environment({ deployment: deployment({ waits_for_try: tryRef }) })] });
    expect(await screen.findByText("Waits for Linh Tran's try of daily_sales", undefined, LONG)).toBeTruthy();
    await userEvent.click(await screen.findByRole("button", { name: "Stop the try" }, LONG));
    await waitFor(() => expect(calls.some((c) => c.startsWith("POST") && c.endsWith("/tries/t1/stop"))).toBe(true), LONG);
  });

  it("shows no Stop button to who may not stop the try", async () => {
    const tryRef = { id: "t1", dag_id: "daily_sales", commit: "a", started_by: { id: "u", display_name: "Linh Tran" }, since: at(0) };
    open({ environments: [environment({ deployment: deployment({ waits_for_try: tryRef }) })] }, undefined, undefined, () => {
      replies.stop = false;
    });
    expect(await screen.findByText("Waits for Linh Tran's try of daily_sales", undefined, LONG)).toBeTruthy();
    await waitFor(() => expect(calls.some((c) => c.endsWith("/tries/t1"))).toBe(true), LONG);
    await new Promise((r) => setTimeout(r, 50));
    expect(screen.queryByRole("button", { name: "Stop the try" })).toBeNull();
  });

  it("names the DAGs and their state in each environment with Airflow", async () => {
    const long = "d".repeat(250);
    open({
      environments: [environment()],
      dags: [
        { dag_id: long, change: "new", environments: [{ environment_id: "env-prod", state: "waiting" }] },
        { dag_id: "b", change: "teleported" as never, environments: [{ environment_id: "env-prod", state: "sideways" as never }] },
        { dag_id: "c", change: null, environments: [] },
      ],
    });
    const table = await screen.findByRole("table", { name: "DAGs in this release" }, LONG);
    const rows = within(table).getAllByRole("row").slice(1);
    expect(rows.map((r) => within(r).getAllByRole("cell").map((c) => c.textContent))).toEqual([
      [long, "New", "Waiting"],
      ["b", "Unknown step", "Unknown step"],
      ["c", "—", "Unknown"],
    ]);
  });

  it("shows 200 DAGs", async () => {
    open({ dags: Array.from({ length: 200 }, (_, i) => ({ dag_id: `dag_${i}`, change: "none", environments: [] })) });
    const table = await screen.findByRole("table", undefined, LONG);
    expect(within(table).getAllByRole("row")).toHaveLength(201);
  });

  it("has no change column when nothing can be compared, and never says None", async () => {
    open({ previous_release: null, dags: [{ dag_id: "a", change: null, environments: [] }] });
    const table = await screen.findByRole("table", undefined, LONG);
    expect(within(table).queryByText(/Change from/)).toBeNull();
    expect(within(table).queryByText("None")).toBeNull();
  });

  it.each([
    [{ dags: [] }, "This release has no DAGs."],
    [{ dags: [], dag_check: null }, "The DAG files of this release have not been checked yet."],
  ])("says %#", async (over, text) => {
    open(over);
    expect(await screen.findByText(text, undefined, LONG)).toBeTruthy();
  });

  it("has no DAG table without Airflow", async () => {
    open({ environments: [environment({ airflow: false })] });
    await card("production");
    expect(screen.queryByText("DAGs in this release")).toBeNull();
  });

  it("says a release that does not exist, and does not ask again", async () => {
    open({}, undefined, [], () => (replies.rollout = { status: 404, body: { error: "no", code: "not_found" } }));
    expect(await screen.findByText("This release does not exist.", undefined, LONG)).toBeTruthy();
    const asked = calls.filter((c) => c.endsWith("/rollout")).length;
    await new Promise((r) => setTimeout(r, 3500));
    expect(calls.filter((c) => c.endsWith("/rollout"))).toHaveLength(asked);
  });

  it("puts the refusal in place of the page when the right is taken away while it is open", async () => {
    open({ environments: [environment({ deployment: deployment({ steps: waiting }) })] });
    await card("production");
    replies.rollout = { status: 403, body: { error: "forbidden" } };
    expect(await screen.findByText(/dbt:release:read/, undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("region", { name: "production" })).toBeNull();
  });
});

describe("the old address of a deployment", () => {
  it("replaces itself, so Back leaves for where one came from", async () => {
    open({}, "deploy/p1/deployments/dep-8", ["/inbox"]);
    await waitFor(() => expect(where()).toBe("/pipelines/acme/deploy/p1/releases/rel-8?deployment=dep-8"), LONG);
    await userEvent.click(screen.getByRole("button", { name: "browser back" }));
    expect(await screen.findByText("The inbox")).toBeTruthy();
    expect(where()).toBe("/inbox");
  });

  it("says a deployment that is not the newest is older, and links the newest", async () => {
    open({ environments: [environment({ deployment: null })] }, "deploy/p1/releases/rel-8?deployment=dep-8");
    expect(await screen.findByText(/An older deployment of r8 to production\./, undefined, LONG)).toBeTruthy();
    expect(screen.getByRole("link", { name: "Show the newest" }).getAttribute("href")).toBe("/pipelines/acme/deploy/p1/releases/rel-9?deployment=dep-9");
  });

  it.each([
    [404, "not_found", /This deployment does not exist\./],
    [403, "forbidden", /dbt:release:read/],
  ])("keeps today's message on a %i", async (status, code, text) => {
    open({}, "deploy/p1/deployments/nope", [], () => (replies.deployment = { status, body: { error: "forbidden", code } }));
    expect(await screen.findByText(text, undefined, LONG)).toBeTruthy();
    expect(where()).toBe("/pipelines/acme/deploy/p1/deployments/nope");
  });
});

describe("who created the release", () => {
  it("names the creator the rollout answer gives", async () => {
    open({ release_created_by: { id: "u-9", display_name: "Mai Pham" } });
    expect(await screen.findByText(/created by Mai Pham,/, undefined, LONG)).toBeTruthy();
  });

  it("leaves 'created by' out when the answer names nobody", async () => {
    open({ release_created_by: null });
    const line = await screen.findByText(/· created/, undefined, LONG);
    expect(line.textContent).not.toMatch(/created by/);
  });
});

describe("the release page after a read that failed", () => {
  const bad = { status: 502, body: { error: "bad gateway" } };
  const reads = () => calls.filter((c) => c.endsWith("/rollout")).length;
  const later = () => vi.advanceTimersByTimeAsync(11_000);
  const line = () => screen.queryByText(/Could not update this release since/);
  afterEach(() => {
    vi.useRealTimers();
  });
  const start = (tweak?: () => void) => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    open({}, undefined, [], tweak);
  };

  it("reads again after a 502 and recovers when it never had data", async () => {
    start(() => (replies.rollout = bad));
    expect(await screen.findByRole("alert", undefined, LONG)).toBeTruthy();
    replies.rollout = { status: 200, body: rollout() };
    await later();
    expect(await card("production")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(line()).toBeNull();
  });

  it("keeps the page while 502 goes on, says since when, and drops the line once a read works", async () => {
    start();
    await card("production");
    replies.rollout = bad;
    await later();
    await waitFor(() => expect(line()).toBeTruthy(), LONG);
    const before = reads();
    await later();
    await later();
    expect(reads()).toBeGreaterThan(before);
    expect(screen.getByRole("region", { name: "production" })).toBeTruthy();
    expect(line()?.textContent).toMatch(/since \d/);
    replies.rollout = { status: 200, body: rollout() };
    await later();
    await waitFor(() => expect(line()).toBeNull(), LONG);
  });

  it("takes the data away and stops on a 404 after data", async () => {
    start();
    await card("production");
    replies.rollout = { status: 404, body: { error: "release not found", code: "not_found" } };
    await later();
    expect(await screen.findByText("This release does not exist.", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("region", { name: "production" })).toBeNull();
    const before = reads();
    await later();
    expect(reads()).toBe(before);
  });

  it("takes the data away and stops on a 403 after data", async () => {
    start();
    await card("production");
    replies.rollout = { status: 403, body: { error: "You may no longer read releases.", code: "forbidden" } };
    await later();
    await waitFor(() => expect(screen.queryByRole("region", { name: "production" })).toBeNull(), LONG);
    const before = reads();
    await later();
    expect(reads()).toBe(before);
  });
});
