import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { costSentence, formatDuration } from "@/routes/dbt/deploy/RedeployScheduleDialog";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:environment:read", "dbt:release:read", "dbt:job:read", "dbt:run:read"];
const DEPLOYER = [...READ, "dbt:deploy"];

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});
beforeEach(() => localStorage.clear());

const env = (over: Record<string, unknown> = {}) => ({
  id: "env1",
  project_id: PROJECT,
  name: "prod",
  kind: "deployment",
  deployment_type: "production",
  git_ref: null,
  target_catalog: "analytics",
  target_schema: "marts",
  dbt_version: "1.9.4",
  env_vars: {},
  run_as: { principal: "svc" },
  job_count: 0,
  state: null,
  release_id: "rel1",
  viewer_can: { request: true, approve: true, rollback: true },
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
  wap: { enabled: true, adopted: true },
  ...over,
});

const schedule = (over: Record<string, unknown> = {}) => ({
  environment_id: "env1",
  enabled: true,
  cadence: "daily",
  hour: 2,
  minute: 30,
  weekday: null,
  timezone: "Asia/Ho_Chi_Minh",
  next_run_at: "2026-12-30T01:30:00Z",
  state: "scheduled",
  last_run_at: null,
  last_status: null,
  last_message: null,
  last_deployment_id: null,
  consecutive_failures: 0,
  owner: "u1",
  owner_name: "Alex",
  paused_reason: null,
  needs_approval: false,
  required_approvals: 0,
  approvals: 0,
  approved_release_id: null,
  approval_lapsed: false,
  ...over,
});

function open(seed?: (s: FakeDbtServer) => void) {
  const server = new FakeDbtServer({ permissions: DEPLOYER });
  server.environments.push(env());
  seed?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/deploy`]}>
          <Routes>
            <Route
              path="/explore/:workspace/dbt/*"
              element={
                <RequireFeature feature="dbt">
                  <DbtRoutes />
                </RequireFeature>
              }
            />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
  return server;
}

async function openDialog(name = "Schedule running the current release again in prod") {
  await userEvent.click(await screen.findByRole("button", { name }, LONG));
  return screen.findByTestId("redeploy-schedule-dialog", undefined, LONG);
}

describe("Scheduled rerun beside Run again on the Deploy page", () => {
  it("shows the cost before saving, creates a daily schedule and sends PUT", async () => {
    const server = open((s) => {
      s.redeployLastBuildSeconds = 252;
    });
    const dialog = await openDialog();
    expect(within(dialog).getByTestId("redeploy-schedule-state")).toHaveTextContent("No schedule");
    expect(within(dialog).getByTestId("redeploy-cost").textContent).toBe(
      "Views and tables are built again; snapshots and incremental models add what is new — the last build took 4m 12s.",
    );
    expect(sent(server, "PUT", "/environments/env1/redeploy-schedule")).toHaveLength(0);
    await userEvent.click(within(dialog).getByRole("button", { name: "Create schedule" }));
    await waitFor(() => expect(sent(server, "PUT", "/environments/env1/redeploy-schedule")).toHaveLength(1), LONG);
    const body = sent(server, "PUT", "/environments/env1/redeploy-schedule")[0].body as Record<string, unknown>;
    expect(body).toMatchObject({ cadence: "daily", hour: 2, minute: 30, weekday: null, enabled: true });
    expect(typeof body.timezone).toBe("string");
    expect((within(dialog).getByTestId("redeploy-schedule-state").textContent) ?? "").toContain("Scheduled");
  });

  it("shows waiting approval and 'Needs approval again' after a lapse, and approves it (guard: dbt:deploy)", async () => {
    const server = open((s) => {
      s.redeploySchedules.env1 = schedule({
        state: "waiting_approval",
        approval_lapsed: true,
        needs_approval: true,
        required_approvals: 1,
        approvals: 0,
        approved_release_id: null,
        next_run_at: null,
        owner: "someone-else",
      });
    });
    const dialog = await openDialog();
    expect(within(dialog).getByTestId("redeploy-schedule-state")).toHaveTextContent("Needs approval again");
    expect(within(dialog).getByTestId("redeploy-approval").textContent).toContain("Needs approval again");
    expect(dialog.textContent).toContain("Runs wait until it is approved again.");
    await userEvent.click(within(dialog).getByTestId("redeploy-approve"));
    await waitFor(() => expect(sent(server, "POST", "/environments/env1/redeploy-schedule/approve")).toHaveLength(1), LONG);
    await waitFor(
      () => expect((within(dialog).getByTestId("redeploy-schedule-state").textContent) ?? "").toContain("Scheduled"),
      LONG,
    );
  });

  const waiting = (over: Record<string, unknown> = {}) =>
    schedule({ state: "waiting_approval", needs_approval: true, required_approvals: 1, next_run_at: null, owner: "someone-else", ...over });
  const release = (id: string, number: number, sha: string) => ({
    id,
    number,
    label: `2026.12.${number}`,
    sha: sha.repeat(40),
    branch: "main",
    tags: [],
    commit_message: "change",
    commit_author: null,
    created_by: null,
    created_at: "2026-12-06T09:00:00Z",
    running_in: [],
    source: "manual",
  });
  const releases = [release("rel2", 2, "b"), release("rel1", 1, "a")];

  it("says which release and timing are approved, and sends exactly those", async () => {
    const server = open((s) => {
      s.releases = releases;
      s.redeploySchedules.env1 = waiting();
    });
    const dialog = await openDialog();
    await waitFor(
      () => expect(within(dialog).getByTestId("redeploy-approving").textContent).toBe("Release 2026.12.1, daily at 02:30 (Asia/Ho_Chi_Minh)."),
      LONG,
    );
    await userEvent.click(within(dialog).getByTestId("redeploy-approve"));
    await waitFor(() => expect(sent(server, "POST", "/environments/env1/redeploy-schedule/approve")).toHaveLength(1), LONG);
    expect(sent(server, "POST", "/environments/env1/redeploy-schedule/approve")[0].body).toEqual({
      release_id: "rel1",
      cadence: "daily",
      hour: 2,
      minute: 30,
      weekday: null,
      timezone: "Asia/Ho_Chi_Minh",
    });
  });

  it("says what changed when the release or timing moved, and asks again", async () => {
    const server = open((s) => {
      s.releases = releases;
      s.redeploySchedules.env1 = waiting();
    });
    const dialog = await openDialog();
    await waitFor(() => expect(within(dialog).getByTestId("redeploy-approving").textContent).toContain("2026.12.1"), LONG);
    server.environments[0].release_id = "rel2";
    server.redeploySchedules.env1 = waiting({ cadence: "hourly", hour: null, minute: 15, timezone: "UTC" });
    await userEvent.click(within(dialog).getByTestId("redeploy-approve"));
    const changed = await within(dialog).findByTestId("redeploy-changed", undefined, LONG);
    expect(changed.textContent).toContain("Release: 2026.12.1 → 2026.12.2");
    expect(changed.textContent).toContain("Timing: daily at 02:30 (Asia/Ho_Chi_Minh) → every hour at minute 15 (UTC)");
    expect(within(dialog).getByTestId("redeploy-approving").textContent).toBe("Release 2026.12.2, every hour at minute 15 (UTC).");
    await userEvent.click(within(dialog).getByTestId("redeploy-approve"));
    await waitFor(() => expect(within(dialog).getByTestId("redeploy-schedule-state")).toHaveTextContent("Scheduled"), LONG);
    expect(within(dialog).queryByTestId("redeploy-changed")).toBeNull();
  });

  it("offers take-over when the owner can no longer deploy, and not otherwise", async () => {
    open((s) => {
      s.redeploySchedules.env1 = schedule({ owner: "someone-else" });
    });
    const dialog = await openDialog();
    await waitFor(() => expect(within(dialog).getByTestId("redeploy-schedule-state")).toHaveTextContent("Scheduled"), LONG);
    expect(within(dialog).queryByTestId("redeploy-takeover")).toBeNull();
    cleanup();
    vi.unstubAllGlobals();
    const server = open((s) => {
      s.redeploySchedules.env1 = waiting({ take_over_open: true });
    });
    const stuck = await openDialog();
    await userEvent.click(await within(stuck).findByTestId("redeploy-takeover", undefined, LONG));
    await waitFor(() => expect(sent(server, "POST", "/environments/env1/redeploy-schedule/take-over")).toHaveLength(1), LONG);
  });

  it("keeps the way to an existing schedule when safe publish is switched off", async () => {
    open((s) => {
      s.environments[0] = env({ wap: { enabled: false, adopted: false }, has_redeploy_schedule: true });
      s.redeploySchedules.env1 = schedule();
    });
    const dialog = await openDialog();
    expect(screen.queryByRole("button", { name: "Run the current release again in prod", hidden: true })).toBeNull();
    expect(dialog).toBeTruthy();
  });

  it("shows paused with its plain reason and takes it over", async () => {
    const server = open((s) => {
      s.redeploySchedules.env1 = schedule({
        state: "paused",
        paused_reason: "Paused: the owner can no longer deploy to this environment. Somebody who may deploy can take it over.",
        next_run_at: null,
        owner: "someone-else",
      });
    });
    const dialog = await openDialog();
    expect(within(dialog).getByTestId("redeploy-schedule-state")).toHaveTextContent("Paused");
    expect(within(dialog).getByTestId("redeploy-paused-reason").textContent).toContain("the owner can no longer deploy");
    await userEvent.click(within(dialog).getByTestId("redeploy-takeover"));
    await waitFor(() => expect(sent(server, "POST", "/environments/env1/redeploy-schedule/take-over")).toHaveLength(1), LONG);
    await waitFor(
      () => expect((within(dialog).getByTestId("redeploy-schedule-state").textContent) ?? "").toContain("Scheduled"),
      LONG,
    );
  });

  it("shows running, and failed after three failures in a row without switching the schedule off", async () => {
    open((s) => {
      s.redeploySchedules.env1 = schedule({ state: "running", last_status: "running", last_deployment_id: "dep9" });
    });
    const dialog = await openDialog();
    expect(within(dialog).getByTestId("redeploy-schedule-state")).toHaveTextContent("Running");
    expect(within(dialog).getByTestId("redeploy-running").textContent).toContain("Readers keep the previous data");
    cleanup();
    vi.unstubAllGlobals();
    open((s) => {
      s.redeploySchedules.env1 = schedule({
        state: "failed",
        last_status: "failed",
        last_message: "The audit failed; readers kept the previous data.",
        consecutive_failures: 3,
        enabled: true,
      });
    });
    const failed = await openDialog();
    expect(within(failed).getByTestId("redeploy-schedule-state")).toHaveTextContent("Failed");
    expect(within(failed).getByTestId("redeploy-failures").textContent).toContain("failed 3 times in a row");
    expect(failed.textContent).toContain("The schedule stays on; the next run comes at its time.");
    expect((within(failed).getByRole("switch") as HTMLButtonElement).getAttribute("aria-checked")).toBe("true");
  });

  it("is keyboard reachable: labels, escape closes, and the form edits weekly cadence", async () => {
    const server = open();
    const dialog = await openDialog();
    expect(within(dialog).getByLabelText("Repeat")).toBeTruthy();
    expect(within(dialog).getByLabelText("Time")).toBeTruthy();
    expect(within(dialog).getByLabelText("Time zone")).toBeTruthy();
    expect(within(dialog).getByLabelText("On")).toBeTruthy();
    await userEvent.click(within(dialog).getByLabelText("Repeat"));
    await userEvent.click(await screen.findByRole("option", { name: "Weekly" }));
    expect(within(dialog).getByLabelText("Weekday")).toBeTruthy();
    await userEvent.click(within(dialog).getByRole("button", { name: "Create schedule" }));
    await waitFor(() => expect(sent(server, "PUT", "/environments/env1/redeploy-schedule")).toHaveLength(1), LONG);
    expect(sent(server, "PUT", "/environments/env1/redeploy-schedule")[0].body).toMatchObject({
      cadence: "weekly",
      weekday: 1,
      hour: 2,
      minute: 30,
    });
    fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("redeploy-schedule-dialog")).toBeNull(), LONG);
  });

  it("formats the cost sentence and duration", () => {
    expect(formatDuration(45)).toBe("45s");
    expect(formatDuration(252)).toBe("4m 12s");
    expect(formatDuration(300)).toBe("5m");
    expect(costSentence(null)).toBe("Views and tables are built again; snapshots and incremental models add what is new.");
    expect(costSentence(252)).toContain("the last build took 4m 12s");
  });
});

const sent = (server: FakeDbtServer, method: string, suffix: string) =>
  server.calls.filter((c) => c.method === method && c.path.endsWith(suffix));
