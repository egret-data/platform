import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { FIXED_NOW } from "./fakeWorkspaceRuns";
import { PROD_ENV_ID, TODAY } from "./fakeBackfills";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:run:read"];
const MANAGE = [...READ, "pipeline:manage", "dbt:job:run"];
const ALL = [...MANAGE, "pipeline:backfill"];
const DECIDE = [...ALL, "dbt:deploy"];
let server: FakeDbtServer;

beforeEach(() => { localStorage.clear(); vi.useFakeTimers({ toFake: ["Date"] }); vi.setSystemTime(FIXED_NOW); });
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); });

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function setup(path: string, permissions: string[] = ALL, tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.wsRuns.seed();
  server.seedPipelineRuns();
  tweak?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${path}`]}>
          <Where />
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
            <Route path="/pipelines/:workspace/*" element={<RequireFeature feature="dbt"><PipelinesRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const DETAIL = `${PROJECT}/pipelines/daily_sales`;
const posts = (suffix: string) => server.calls.filter((c) => c.method === "POST" && c.path.includes(suffix));
const user = () => userEvent.setup({ advanceTimers: () => {} });

async function openWizard() {
  await user().click(await screen.findByTestId("backfill-open", undefined, LONG));
  return screen.findByTestId("backfill-wizard");
}
const setDay = async (label: string, value: string) => {
  const el = screen.getByLabelText(label) as HTMLInputElement;
  await user().clear(el);
  await user().type(el, value);
};

describe("Backfill wizard", () => {
  it("previews a week and says what will build, skip and why a day is blocked", async () => {
    setup(DETAIL);
    await openWizard();
    await setDay("From", "2026-12-02");
    await user().click(screen.getByTestId("backfill-preview"));
    const sum = await screen.findByTestId("plan-summary", undefined, LONG);
    expect(sum.textContent).toContain("9 partitions: 4 to build, 4 skipped, 1 blocked.");
    expect(sum.textContent).toContain("about 21 min at 1 at a time");
    expect(within(screen.getByTestId("plan-grid")).getByTestId("cell-2026-12-02").getAttribute("data-status")).toBe("Blocked, input not ready");
    expect(screen.getByTestId("blocked-2026-12-02").textContent).toContain("raw_orders for 2026-12-02 is not ready");
    expect(posts("/backfills/plan")[0].body).toMatchObject({ env: PROD_ENV_ID, from: "2026-12-02", to: TODAY, mode: "missing", max_parallel: 1 });
    const skipped = screen.getAllByTestId(/^skipped-/).map((e) => e.textContent);
    expect(skipped.every((t) => t?.includes("skipped: already built on this release."))).toBe(true);
    expect(skipped.join(" ")).toContain("2026-12-03");
  });

  it("puts consecutive skipped days on one line instead of one line per day", async () => {
    setup(DETAIL);
    await openWizard();
    await setDay("From", "2026-01-01");
    await user().click(screen.getByTestId("backfill-preview"));
    await screen.findByTestId("plan-summary", undefined, LONG);
    const lines = screen.getAllByTestId(/^skipped-/);
    expect(lines.length).toBeLessThanOrEqual(4);
    expect(lines[0].textContent).toBe("2026-01-01 to 2026-12-01 are skipped: already built on this release.");
    expect(screen.getByTestId("blocked-2026-12-02").textContent).toBe("2026-12-02 is blocked: raw_orders for 2026-12-02 is not ready.");
  });

  it("says a plan error in an alert so a screen reader reads it", async () => {
    setup(DETAIL);
    await openWizard();
    server.failNext.set("POST /pipelines/daily_sales/backfills/plan", { status: 409, body: { error: "x", code: "pipeline_invalid" } });
    await user().click(screen.getByTestId("backfill-preview"));
    const err = await screen.findByTestId("plan-error", undefined, LONG);
    expect(err.closest('[role="alert"]')).not.toBeNull();
  });

  it("says in words that a pipeline with problems cannot be previewed", async () => {
    setup(DETAIL);
    await openWizard();
    server.failNext.set("POST /pipelines/daily_sales/backfills/plan", { status: 409, body: { error: "x", code: "pipeline_invalid" } });
    await user().click(screen.getByTestId("backfill-preview"));
    expect((await screen.findByTestId("plan-error", undefined, LONG)).textContent).toContain("has problems in its file");
  });

  it("refuses a range before the pipeline start or longer than 366 days without calling the server", async () => {
    setup(DETAIL);
    await openWizard();
    await setDay("From", "2024-12-01");
    expect(screen.getByTestId("range-problem").textContent).toContain("starts on 2025-01-01");
    await setDay("From", "2025-12-01");
    expect(screen.getByTestId("range-problem").textContent).toContain("at most 366 days");
    expect((screen.getByTestId("backfill-preview") as HTMLButtonElement).disabled).toBe(true);
    expect(posts("/backfills/plan")).toHaveLength(0);
  });

  it("keeps step 1 and shows the error inline when the dry run fails", async () => {
    setup(DETAIL);
    await openWizard();
    await setDay("Models to build (optional)", "tag:nothing");
    await user().click(screen.getByTestId("backfill-preview"));
    expect((await screen.findByTestId("plan-error", undefined, LONG)).textContent).toContain("That selector matches no models");
    expect((screen.getByLabelText("Models to build (optional)") as HTMLInputElement).value).toBe("tag:nothing");
  });

  it("locks Run backfill when nothing needs to run, in missing mode", async () => {
    setup(DETAIL);
    await openWizard();
    await setDay("From", "2026-12-09");
    await setDay("To", "2026-12-09");
    await user().click(screen.getByTestId("backfill-preview"));
    expect((await screen.findByTestId("plan-nothing", undefined, LONG)).textContent).toBe("Nothing to run in this range.");
    expect((screen.getByTestId("backfill-next") as HTMLButtonElement).disabled).toBe(true);
  });

  it("asks for the pipeline name in production, warns about the pool, then opens the backfill", async () => {
    setup(DETAIL);
    await openWizard();
    await setDay("From", "2026-12-08");
    await user().click(screen.getByTestId("backfill-preview"));
    await screen.findByTestId("plan-summary", undefined, LONG);
    await user().click(screen.getByTestId("backfill-next"));
    expect((await screen.findByTestId("warn-prod_write")).textContent).toContain("production");
    expect(screen.getByTestId("warn-pool_contended").textContent).toContain("lake_write");
    expect(screen.getByTestId("needs-approval")).toBeTruthy();
    const run = screen.getByTestId("backfill-run") as HTMLButtonElement;
    expect(run.disabled).toBe(true);
    await user().type(screen.getByLabelText(/Type daily_sales to confirm/), "daily_sales");
    expect(run.textContent).toBe("Request backfill");
    await user().click(run);
    await waitFor(() => expect(screen.getByTestId("where").textContent).toMatch(/\/backfills\/.+\/bf-101$/), LONG);
    expect(posts("/backfills")[1].body).toMatchObject({ env: PROD_ENV_ID, confirm: "daily_sales" });
    expect(await screen.findByTestId("approval-note", undefined, LONG)).toBeTruthy();
  });

  it("offers Back to preview when the partitions changed since the preview", async () => {
    setup(DETAIL, ALL, (s) => { s.backfills.stale = true; });
    await openWizard();
    await user().click(screen.getByTestId("backfill-preview"));
    await screen.findByTestId("plan-summary", undefined, LONG);
    await user().click(screen.getByTestId("backfill-next"));
    await user().type(await screen.findByLabelText(/Type daily_sales to confirm/), "daily_sales");
    await user().click(screen.getByTestId("backfill-run"));
    const err = await screen.findByTestId("create-error", undefined, LONG);
    expect(err.textContent).toContain("Partitions changed since the preview");
    await user().click(within(err).getByRole("button", { name: "Back to preview" }));
    expect(screen.getByTestId("backfill-preview")).toBeTruthy();
  });

  it("offers Back to preview when the preview already started a backfill", async () => {
    setup(DETAIL, ALL);
    await openWizard();
    await user().click(screen.getByTestId("backfill-preview"));
    await screen.findByTestId("plan-summary", undefined, LONG);
    await user().click(screen.getByTestId("backfill-next"));
    server.failNext.set("POST /pipelines/daily_sales/backfills", { status: 409, body: { error: "x", code: "plan_token_used" } });
    await user().type(await screen.findByLabelText(/Type daily_sales to confirm/, undefined, LONG), "daily_sales");
    await user().click(screen.getByTestId("backfill-run"));
    const err = await screen.findByTestId("create-error", undefined, LONG);
    expect(err.textContent).toContain("This preview already started a backfill");
    await user().click(within(err).getByRole("button", { name: "Back to preview" }));
    expect(screen.getByTestId("backfill-preview")).toBeTruthy();
  });

  it("says in words when the server finds nothing to build", async () => {
    setup(DETAIL, ALL);
    await openWizard();
    await setDay("From", "2026-12-08");
    await user().click(screen.getByTestId("backfill-preview"));
    await screen.findByTestId("plan-summary", undefined, LONG);
    await user().click(screen.getByTestId("backfill-next"));
    server.failNext.set("POST /pipelines/daily_sales/backfills", { status: 422, body: { error: "x", code: "nothing_to_build" } });
    await user().type(await screen.findByLabelText(/Type daily_sales to confirm/, undefined, LONG), "daily_sales");
    await user().click(screen.getByTestId("backfill-run"));
    expect((await screen.findByTestId("create-error", undefined, LONG)).textContent).toContain("already built or blocked");
  });

  it("says nothing to run, and does not continue, when the plan skips every day", async () => {
    setup(DETAIL, ALL, (s) => { s.backfills.allSkipped = true; });
    await openWizard();
    await user().click(screen.getByTestId("backfill-preview"));
    await screen.findByTestId("plan-summary", undefined, LONG);
    expect(screen.getByTestId("plan-nothing").textContent).toBe("Nothing to run in this range.");
    expect((screen.getByTestId("backfill-next") as HTMLButtonElement).disabled).toBe(true);
    expect(screen.queryByTestId("plan-error")).toBeNull();
  });

  it("does not say 0 model runs when the manifest was not read", async () => {
    setup(DETAIL, ALL, (s) => { s.backfills.noManifest = true; });
    await openWizard();
    await user().click(screen.getByTestId("backfill-preview"));
    const sum = await screen.findByTestId("plan-summary", undefined, LONG);
    expect(sum.textContent).toContain("The number of models and the time are not known yet.");
    expect(sum.textContent).not.toMatch(/\b0 model/);
    expect(screen.queryByTestId("plan-models")).toBeNull();
    expect(screen.queryByText(/Models:/)).toBeNull();
  });

  it("says the number of model runs and the time when the models are known", async () => {
    setup(DETAIL, ALL);
    await openWizard();
    await user().click(screen.getByTestId("backfill-preview"));
    const sum = await screen.findByTestId("plan-summary", undefined, LONG);
    expect(sum.textContent).toMatch(/\d+ model runs/);
    expect(sum.textContent).not.toContain("not known yet");
    expect(screen.getByTestId("plan-models").textContent).toMatch(/^Models: \S/);
  });

  it.each([
    [422, "plan_token_invalid", "The preview is no longer valid. Preview again."],
    [422, "plan_mismatch", "The settings changed after the preview. Preview again."],
    [409, "plan_expired", "The preview expired. Preview again."],
    [409, "plan_stale", "Partitions changed since the preview. Preview again."],
  ])("says %i %s in words and offers Back to preview", async (status, code, words) => {
    setup(DETAIL);
    await openWizard();
    await user().click(screen.getByTestId("backfill-preview"));
    await screen.findByTestId("plan-summary", undefined, LONG);
    await user().click(screen.getByTestId("backfill-next"));
    await user().type(await screen.findByLabelText(/Type daily_sales to confirm/, undefined, LONG), "daily_sales");
    server.failNext.set("POST /pipelines/daily_sales/backfills", { status, body: { error: code, code } });
    await user().click(screen.getByTestId("backfill-run"));
    const err = await screen.findByTestId("create-error", undefined, LONG);
    expect(err.textContent).toContain(words);
    expect(err.textContent).not.toContain(code);
    expect(within(err).getByRole("button", { name: "Back to preview" })).toBeTruthy();
  });

  it("names the pipeline:backfill permission the server wants", async () => {
    setup(DETAIL);
    await openWizard();
    server.permissions = MANAGE;
    await user().click(screen.getByTestId("backfill-preview"));
    expect((await screen.findByTestId("plan-error", undefined, LONG)).textContent).toContain("pipeline:backfill");
  });
});

describe("Backfill approval and cancel", () => {
  const WAIT = `backfills/${PROJECT}/bf-wait`;
  it("approves a backfill someone else requested, and it starts", async () => {
    setup(WAIT, DECIDE, (s) => s.backfills.seedAwaitingApproval());
    expect((await screen.findByTestId("approval-note", undefined, LONG)).textContent).toContain("Waiting for 1 approval");
    await user().click(screen.getByTestId("bf-approve"));
    await waitFor(() => expect(posts("/approve")).toHaveLength(1), LONG);
    await waitFor(() => expect(screen.queryByTestId("approval-note")).toBeNull(), LONG);
    expect(screen.queryByTestId("bf-approve")).toBeNull();
  });

  it("blocks self-approval up front and names why", async () => {
    setup(WAIT, DECIDE, (s) => s.backfills.seedAwaitingApproval(true));
    const approve = (await screen.findByTestId("bf-approve", undefined, LONG)) as HTMLButtonElement;
    await waitFor(() => expect(approve.disabled).toBe(true), LONG);
    expect(approve.parentElement?.getAttribute("title")).toContain("someone else has to approve or reject it");
    const reject = screen.getByTestId("bf-reject") as HTMLButtonElement;
    expect(reject.disabled).toBe(true);
    expect(reject.parentElement?.getAttribute("title")).toContain("someone else has to approve or reject it");
  });

  it("says so when the server refuses a self-approval", async () => {
    setup(WAIT, DECIDE, (s) => s.backfills.seedAwaitingApproval());
    server.failNext.set("POST /backfills/bf-wait/approve", { status: 403, body: { error: "no", code: "self_approval" } });
    await user().click(await screen.findByTestId("bf-approve", undefined, LONG));
    expect((await screen.findByTestId("action-error", undefined, LONG)).textContent).toContain("cannot approve a backfill you requested");
  });

  it("rejects only with a reason", async () => {
    setup(WAIT, DECIDE, (s) => s.backfills.seedAwaitingApproval());
    await user().click(await screen.findByTestId("bf-reject", undefined, LONG));
    const go = screen.getByTestId("bf-reject-confirm") as HTMLButtonElement;
    expect(go.disabled).toBe(true);
    await user().type(screen.getByTestId("bf-reject-reason"), "Wrong range");
    expect(go.disabled).toBe(false);
    await user().click(go);
    await waitFor(() => expect(posts("/reject")[0].body).toEqual({ reason: "Wrong range" }), LONG);
    expect((await screen.findByTestId("rejected-note", undefined, LONG)).textContent).toContain("Rejected by You");
    expect(screen.getByTestId("rejected-reason").textContent).toBe("Wrong range");
    expect(screen.getByTestId("rejected-note").textContent).toMatch(/ago\. Reason:/);
  });

  it("the Reject dialog does not promise the requester sees the reason", async () => {
    setup(WAIT, DECIDE, (s) => s.backfills.seedAwaitingApproval());
    await user().click(await screen.findByTestId("bf-reject", undefined, LONG));
    expect(await screen.findByText("No day will run. The reason is saved with your decision.", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText(/sees your reason/)).toBeNull();
  });

  it("locks Approve and Reject without dbt:deploy", async () => {
    setup(WAIT, ALL, (s) => s.backfills.seedAwaitingApproval());
    const approve = (await screen.findByTestId("bf-approve", undefined, LONG)) as HTMLButtonElement;
    expect(approve.disabled).toBe(true);
    expect(approve.parentElement?.getAttribute("title")).toBe("You need the dbt:deploy permission.");
    expect((screen.getByTestId("bf-reject") as HTMLButtonElement).disabled).toBe(true);
  });

  it("offers to stop the running days too, and sends it", async () => {
    setup(`backfills/${PROJECT}/bf-1`, ALL, (s) => s.backfills.seedRunningBackfill());
    await user().click(await screen.findByTestId("bf-cancel", undefined, LONG));
    await user().click(screen.getByTestId("bf-include-running"));
    await user().click(screen.getByTestId("bf-cancel-confirm"));
    await waitFor(() => expect(posts("/cancel")[0].body).toEqual({ include_running: true }), LONG);
  });
});

describe("Backfill detail", () => {
  const BF = `backfills/${PROJECT}/bf-1`;
  it("names the release by its label, with the id in the tooltip", async () => {
    setup(BF, [...ALL, "dbt:release:read"], (s) => {
      s.backfills.seedRunningBackfill();
      s.releases = [{ id: "rel-12", label: "release-12", number: 12, created_at: "2026-12-01T00:00:00Z" }];
    });
    const label = await screen.findByText("release-12", undefined, LONG);
    expect(label).toHaveAttribute("title", "rel-12");
  });

  it("counts the days a cancel dropped", async () => {
    setup(BF, ALL, (s) => s.backfills.seedRunningBackfill());
    await user().click(await screen.findByTestId("bf-cancel", undefined, LONG));
    await user().click(screen.getByTestId("bf-cancel-confirm"));
    expect(await screen.findByText(/\d+ cancelled/, undefined, LONG)).toBeTruthy();
  });

  it("shows progress, the day grid and the failed day with its error", async () => {
    setup(BF, ALL, (s) => s.backfills.seedRunningBackfill());
    expect((await screen.findByTestId("progress-text", undefined, LONG)).textContent).toBe("14/31 partitions");
    expect(screen.getByRole("heading", { name: /Backfill daily_sales/ })).toBeTruthy();
    expect(screen.getByTestId("backfill-grid").children.length).toBe(31);
    await user().click(within(screen.getByTestId("cell-2026-11-21")).getByRole("button"));
    const panel = await screen.findByTestId("bf-cell-detail");
    expect(panel.textContent).toContain("Failed");
    expect(panel.textContent).toContain('Column "currency" not found');
    expect(within(panel).getByRole("link", { name: "Open run" })).toBeTruthy();
  });

  it("says why a day got no run: already built, or which input was not ready", async () => {
    setup(BF, ALL, (s) => s.backfills.seedRunningBackfill());
    await screen.findByTestId("progress-text", undefined, LONG);
    await user().click(within(screen.getByTestId("cell-2026-11-30")).getByRole("button"));
    expect((await screen.findByTestId("bf-part-reason")).textContent).toContain("Already built");
    await user().click(within(screen.getByTestId("cell-2026-12-01")).getByRole("button"));
    expect((await screen.findByTestId("bf-part-reason")).textContent).toContain("raw_orders for 2026-12-01 was not ready");
  });

  it("pauses, resumes and reruns the failed days", async () => {
    setup(BF, ALL, (s) => s.backfills.seedRunningBackfill());
    await user().click(await screen.findByTestId("bf-pause", undefined, LONG));
    await user().click(await screen.findByTestId("bf-resume", undefined, LONG));
    await screen.findByTestId("bf-pause");
    await user().click(screen.getByTestId("bf-rerun-failed"));
    await waitFor(() => expect(posts("/rerun-failed")).toHaveLength(1), LONG);
    await waitFor(() => expect(screen.queryByTestId("bf-rerun-failed")).toBeNull(), LONG);
  });

  it.each([
    ["POST /backfills/bf-1/pause", 409, "backfill_not_active", "bf-pause", "This backfill has finished."],
    ["POST /backfills/bf-1/rerun-failed", 409, "backfill_awaiting_approval", "bf-rerun-failed", "waiting for an approval"],
  ])("says in words when the server refuses %s (%s)", async (route, status, code, button, words) => {
    setup(BF, ALL, (s) => s.backfills.seedRunningBackfill());
    server.failNext.set(route, { status, body: { error: "x", code } });
    await user().click(await screen.findByTestId(button, undefined, LONG));
    expect((await screen.findByTestId("action-error", undefined, LONG)).textContent).toContain(words);
  });

  it("says a day is already running when a rerun of it is refused", async () => {
    setup(BF, ALL, (s) => s.backfills.seedRunningBackfill());
    await screen.findByTestId("progress-text", undefined, LONG);
    await user().click(within(screen.getByTestId("cell-2026-11-21")).getByRole("button"));
    server.failNext.set(`POST /backfills/bf-1/partitions/2026-11-21/rerun`, { status: 409, body: { error: "x", code: "partition_running" } });
    await user().click(await screen.findByTestId("bf-rerun-one", undefined, LONG));
    expect((await screen.findByTestId("action-error", undefined, LONG)).textContent).toContain("already running");
  });

  it("asks before cancelling the rest, and cancels only what is queued", async () => {
    setup(BF, ALL, (s) => s.backfills.seedRunningBackfill());
    await user().click(await screen.findByTestId("bf-cancel", undefined, LONG));
    expect(screen.getByText("Cancel the remaining days?")).toBeTruthy();
    expect(posts("/cancel")).toHaveLength(0);
    await user().click(screen.getByTestId("bf-cancel-confirm"));
    await waitFor(() => expect(posts("/cancel")[0].body).toEqual({ include_running: false }), LONG);
    await waitFor(() => expect(screen.getByText("Cancelled")).toBeTruthy(), LONG);
    expect(screen.queryByTestId("bf-pause")).toBeNull();
  });

  it("locks the controls with the permission named for a reader", async () => {
    setup(BF, READ, (s) => s.backfills.seedRunningBackfill());
    const pause = (await screen.findByTestId("bf-pause", undefined, LONG)) as HTMLButtonElement;
    expect(pause.disabled).toBe(true);
    expect(pause.parentElement?.getAttribute("title")).toBe("You need the pipeline:backfill permission.");
  });

  it("says Backfill not found for an unknown id", async () => {
    setup(`backfills/${PROJECT}/nope`);
    expect((await screen.findByTestId("backfill-error", undefined, LONG)).textContent).toContain("Backfill not found.");
  });

  it("keeps the data and offers Reconnect when a poll fails", async () => {
    // The poll is on the clock: fake the timers too, and move to it instead of sleeping.
    vi.useRealTimers();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.setSystemTime(FIXED_NOW);
    setup(BF, ALL, (s) => s.backfills.seedRunningBackfill());
    await screen.findByTestId("progress-text", undefined, LONG);
    server.permissions = [];
    // The page asks again every 3 s; a refused poll keeps the days on screen and says updates stopped.
    await act(() => vi.advanceTimersByTimeAsync(3500));
    expect((await screen.findByTestId("live-paused", undefined, { timeout: 8000 })).textContent).toContain("Live updates paused.");
    expect(screen.getByTestId("progress-text").textContent).toBe("14/31 partitions");
  });
});
