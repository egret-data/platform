import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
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
import { FakeDbtServer, WS } from "./fakeDbtServer";
import { CAT_ORDERS } from "./fakeCatalog";
import { buildDbtAlert, conditionLine, conditionProblem, defaultDraft, draftProblem } from "@/components/dbt/alerts/dbtAlert";
import { dataDiffPlanLine, dataDiffSummaryLine } from "@/routes/dbt/changes/dataDiff";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const PERMS = ["dbt:read", "dbt:run:read", "dbt:environment:read", "dbt:cr:read", "dbt:ci:preview", "dbt:job:run", "alert:manage"];

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function open(path: string, permissions = PERMS, more?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.seedObservability();
  server.seedChangeRequests();
  more?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${path}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("Inbox: freshness_late", () => {
  it("shows a late source with how late it is and links to its Freshness tab", async () => {
    open("home", PERMS, (s) => s.seedFreshnessLate());
    const link = await screen.findByRole("link", { name: "raw.shop.orders is 7 h late" }, LONG);
    expect(link).toHaveAttribute("href", expect.stringContaining("/dbt/catalog/p1/source.shop.raw.orders?tab=freshness"));
    const row = link.closest("tr") as HTMLElement;
    expect(within(row).getByText("Freshness late")).toBeTruthy();
    expect(within(row).getByText("Late (error)")).toBeTruthy();
  });
});

describe("Data diff in a change request", () => {
  it("is not there while data diff is off", async () => {
    open("changes/p1/12?tab=checks");
    await screen.findByTestId("ci-checks", undefined, LONG);
    expect(screen.queryByTestId("ci-check-data-diff")).toBeNull();
    expect(server.calls.some((c) => c.path.endsWith("/data-diff"))).toBe(false);
  });

  it("says what changed in each model, in words, with no row values", async () => {
    const user = userEvent.setup();
    open("changes/p1/12?tab=checks", PERMS, (s) => s.seedDataDiff("rich"));
    const row = await screen.findByTestId("ci-check-data-diff", undefined, LONG);
    await user.click(within(row).getByRole("button", { name: /Data diff/ }));
    expect((await screen.findByTestId("data-diff-summary", undefined, LONG)).textContent).toContain("6 compared, 2 changed, 1 skipped against r1");
    const stg = screen.getByTestId("data-diff-model-stg_orders");
    expect(within(stg).getByTestId("data-diff-rows").textContent).toContain("1,204,331 → 1,204,390 rows (+59 rows)");
    expect(within(stg).getByTestId("data-diff-keys").textContent).toContain("61 added, 2 removed, 340 changed, 1,203,928 unchanged");
    expect(within(stg).getByText("Columns removed: customer_id")).toBeTruthy();
    expect(stg.textContent).toContain("amount: INT → DECIMAL(18,2)");
    expect(within(stg).getByText(/Rows were removed\. A column was removed\. A column changed type\./)).toBeTruthy();
    expect(within(stg).getByText("masked")).toBeTruthy();
    const bmRow = within(stg).getByText("event_bitmap").closest("tr")!;
    expect(within(bmRow).getByText("not compared")).toBeTruthy();
    expect(within(screen.getByTestId("data-diff-model-revenue")).getByText(/The key is not unique after the change/)).toBeTruthy();
    expect(within(screen.getByTestId("data-diff-model-orders_daily")).getByText("This model is new, so there is nothing to compare with.")).toBeTruthy();
  });

  it("opens Preview on the model from Preview rows", async () => {
    const user = userEvent.setup();
    open("changes/p1/12?tab=checks", PERMS, (s) => s.seedDataDiff("rich"));
    const row = await screen.findByTestId("ci-check-data-diff", undefined, LONG);
    await user.click(within(row).getByRole("button", { name: /Data diff/ }));
    const stg = await screen.findByTestId("data-diff-model-stg_orders", undefined, LONG);
    await user.click(within(stg).getByRole("button", { name: "Preview rows" }));
    expect(await screen.findByTestId("cr-preview", undefined, LONG)).toBeTruthy();
    expect(screen.getByRole("combobox", { name: /Model/ }).textContent).toContain("stg_orders");
  });

  it("offers no Preview rows to someone who may not preview", async () => {
    const user = userEvent.setup();
    open("changes/p1/12?tab=checks", PERMS.filter((p) => p !== "dbt:ci:preview"), (s) => s.seedDataDiff("rich"));
    const row = await screen.findByTestId("ci-check-data-diff", undefined, LONG);
    await user.click(within(row).getByRole("button", { name: /Data diff/ }));
    await screen.findByTestId("data-diff-model-stg_orders", undefined, LONG);
    expect(screen.queryByRole("button", { name: "Preview rows" })).toBeNull();
  });

  it("adds one line to the Plan, and none while data diff is off", async () => {
    open("changes/p1/12?tab=plan", PERMS, (s) => s.seedDataDiff("rich"));
    await waitFor(() => expect(screen.getByTestId("plan-data-diff").textContent).toBe("Data diff: 2 models changed, 1 with removed rows"), LONG);
    cleanup();
    open("changes/p1/12?tab=plan");
    await screen.findByTestId("plan-added", undefined, LONG);
    expect(screen.queryByTestId("plan-data-diff")).toBeNull();
  });
});

describe("Alert me (dbt_alert)", () => {
  it("creates a dbt_alert from a Catalog node and links to Alerts & Reports", async () => {
    const user = userEvent.setup();
    open(`catalog/p1/${encodeURIComponent(CAT_ORDERS)}`);
    await user.click(await screen.findByRole("button", { name: /Alert me about orders/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("New dbt alert")).toBeTruthy();
    expect(within(dialog).getByText(/not the pipeline's on_failure notice/)).toBeTruthy();
    await user.clear(within(dialog).getByLabelText("Send to"));
    await user.type(within(dialog).getByLabelText("Send to"), "data@example.com");
    await user.click(within(dialog).getByRole("button", { name: "Create alert" }));
    expect(await screen.findByRole("button", { name: "View in Alerts & Reports" }, LONG)).toBeTruthy();
    const body = server.calls.find((c) => c.method === "POST" && c.path.endsWith("/alerts"))?.body as Record<string, any>;
    expect(body.type).toBe("dbt_alert");
    expect(body.dbt_condition).toMatchObject({ kind: "node_failed", project_id: "p1", scope: { kind: "node", value: CAT_ORDERS }, send_resolved: true });
    expect(body.grace_period_s).toBe(14400);
    expect(body.crontab).toBe("*/5 * * * *");
    expect(body.recipients).toEqual([{ kind: "email", config: { addresses: ["data@example.com"] } }]);
    expect(server.schedules).toHaveLength(1);
  });

  it("says dbt alerts are not supported yet when the server answers 501", async () => {
    const user = userEvent.setup();
    open(`catalog/p1/${encodeURIComponent(CAT_ORDERS)}`, PERMS, (s) => { s.alertCreateNotImplemented = true; });
    await user.click(await screen.findByRole("button", { name: /Alert me about orders/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("Send to"), "data@example.com");
    await user.click(within(dialog).getByRole("button", { name: "Create alert" }));
    expect((await within(dialog).findByRole("alert", undefined, LONG)).textContent).toContain("not supported on this server yet");
    expect(server.schedules).toHaveLength(0);
  });

  it("says why when the server refuses", async () => {
    const user = userEvent.setup();
    open(`catalog/p1/${encodeURIComponent(CAT_ORDERS)}`, PERMS, (s) => { s.alertCreateError = "name already used"; });
    await user.click(await screen.findByRole("button", { name: /Alert me about orders/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("Send to"), "data@example.com");
    await user.click(within(dialog).getByRole("button", { name: "Create alert" }));
    expect((await within(dialog).findByRole("alert", undefined, LONG)).textContent).toContain("name already used");
  });

  it.each([
    [{ status: 422, code: "dbt_condition_invalid", message: "threshold_pct must be 10..1000" }, "The server did not accept this condition."],
    [{ status: 422, code: "dbt_condition_required", message: "a dbt alert needs dbt_condition" }, "Choose what this alert watches"],
    [{ status: 404, code: "project_not_found", message: "dbt project or environment not found" }, "not in this workspace any more"],
    [{ status: 403, code: "forbidden", message: "You need the alert:manage permission." }, "Ask a workspace admin"],
  ])("says a coded refusal in words (%#)", async (coded, text) => {
    const user = userEvent.setup();
    open(`catalog/p1/${encodeURIComponent(CAT_ORDERS)}`, PERMS, (s) => { s.alertCreateCoded = coded; });
    await user.click(await screen.findByRole("button", { name: /Alert me about orders/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("Send to"), "data@example.com");
    await user.click(within(dialog).getByRole("button", { name: "Create alert" }));
    expect((await within(dialog).findByRole("alert", undefined, LONG)).textContent).toContain(text);
    expect(server.schedules).toHaveLength(0);
  });

  it("creates the alert and shows the server's warnings", async () => {
    const user = userEvent.setup();
    open(`catalog/p1/${encodeURIComponent(CAT_ORDERS)}`, PERMS, (s) => { s.alertCreateWarnings = ["model orders is not in the pinned release"]; });
    await user.click(await screen.findByRole("button", { name: /Alert me about orders/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("Send to"), "data@example.com");
    await user.click(within(dialog).getByRole("button", { name: "Create alert" }));
    expect(await screen.findByText("model orders is not in the pinned release", undefined, LONG)).toBeTruthy();
    expect(server.schedules).toHaveLength(1);
  });

  it("is not offered without alert:manage", async () => {
    open(`catalog/p1/${encodeURIComponent(CAT_ORDERS)}`, PERMS.filter((p) => p !== "alert:manage"));
    await screen.findByTestId("node-table", undefined, LONG);
    // the permission list is optimistic until the workspace answers, so wait for it
    await waitFor(() => expect(screen.queryByRole("button", { name: /Alert me/ })).toBeNull(), LONG);
  });
});

describe("Alert me (dbt_alert): deadline missed", () => {
  async function openDialog(user: ReturnType<typeof userEvent.setup>) {
    open(`catalog/p1/${encodeURIComponent(CAT_ORDERS)}`);
    await user.click(await screen.findByRole("button", { name: /Alert me about orders/ }, LONG));
    return await screen.findByRole("dialog");
  }

  it("shows Finish by and Time zone, hides threshold, offers only the pipeline scope, and sends deadline without threshold_pct", async () => {
    const user = userEvent.setup();
    const dialog = await openDialog(user);

    await user.click(within(dialog).getByLabelText("When"));
    await user.click(await screen.findByRole("option", { name: "Build time is above a limit" }));
    expect(within(dialog).getByLabelText("Above this share of the 14-day median (%)")).toBeTruthy();

    await user.click(within(dialog).getByLabelText("When"));
    await user.click(await screen.findByRole("option", { name: "A pipeline misses its deadline" }));
    expect(within(dialog).queryByLabelText("Above this share of the 14-day median (%)")).toBeNull();
    expect(within(dialog).getByLabelText("Finish by")).toBeTruthy();
    expect(within(dialog).getByLabelText("Time zone")).toBeTruthy();

    await user.click(within(dialog).getByLabelText("Watch"));
    const scopes = await screen.findAllByRole("option");
    expect(scopes.map((o) => o.textContent)).toEqual(["A pipeline"]);
    await user.keyboard("{Escape}");

    await user.type(within(dialog).getByLabelText("Pipeline"), "daily_sales");
    const finish = within(dialog).getByLabelText("Finish by") as HTMLInputElement;
    expect(finish.type).toBe("time");
    await user.type(finish, "06:00");
    expect(finish.value).toBe("06:00");
    const browserZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    expect((within(dialog).getByLabelText("Time zone") as HTMLElement).textContent).toContain(browserZone);
    await user.click(within(dialog).getByLabelText("Time zone"));
    await user.click(await screen.findByRole("option", { name: "Asia/Bangkok" }));
    await user.clear(within(dialog).getByLabelText("Send to"));
    await user.type(within(dialog).getByLabelText("Send to"), "data@example.com");
    await user.click(within(dialog).getByRole("button", { name: "Create alert" }));

    expect(await screen.findByRole("button", { name: "View in Alerts & Reports" }, LONG)).toBeTruthy();
    const body = server.calls.find((c) => c.method === "POST" && c.path.endsWith("/alerts"))?.body as Record<string, any>;
    expect(body.grace_period_s).toBe(14400);
    expect(body.dbt_condition).toMatchObject({
      kind: "deadline_missed",
      project_id: "p1",
      scope: { kind: "pipeline", value: "daily_sales" },
      deadline: { finish_by: "06:00", timezone: "Asia/Bangkok" },
    });
    expect("threshold_pct" in body.dbt_condition).toBe(false);
  });

  it("sends no deadline key when switching back to pipeline_failed", async () => {
    const user = userEvent.setup();
    const dialog = await openDialog(user);
    await user.click(within(dialog).getByLabelText("When"));
    await user.click(await screen.findByRole("option", { name: "A pipeline misses its deadline" }));
    await user.type(within(dialog).getByLabelText("Pipeline"), "daily_sales");
    await user.type(within(dialog).getByLabelText("Finish by"), "06:00");
    await user.click(within(dialog).getByLabelText("When"));
    await user.click(await screen.findByRole("option", { name: "A pipeline fails" }));
    expect(within(dialog).queryByLabelText("Finish by")).toBeNull();
    await user.clear(within(dialog).getByLabelText("Send to"));
    await user.type(within(dialog).getByLabelText("Send to"), "data@example.com");
    await user.click(within(dialog).getByRole("button", { name: "Create alert" }));

    expect(await screen.findByRole("button", { name: "View in Alerts & Reports" }, LONG)).toBeTruthy();
    const body = server.calls.find((c) => c.method === "POST" && c.path.endsWith("/alerts"))?.body as Record<string, any>;
    expect(body.dbt_condition.kind).toBe("pipeline_failed");
    expect("deadline" in body.dbt_condition).toBe(false);
  });

  it("shows a server 422 dbt_condition_invalid in the dialog's error spot", async () => {
    const user = userEvent.setup();
    open(`catalog/p1/${encodeURIComponent(CAT_ORDERS)}`, PERMS, (s) => {
      s.alertCreateCoded = { status: 422, code: "dbt_condition_invalid", message: "deadline.finish_by must be a time from 00:01 to 23:59 (HH:MM)" };
    });
    await user.click(await screen.findByRole("button", { name: /Alert me about orders/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByLabelText("When"));
    await user.click(await screen.findByRole("option", { name: "A pipeline misses its deadline" }));
    await user.type(within(dialog).getByLabelText("Pipeline"), "daily_sales");
    await user.type(within(dialog).getByLabelText("Finish by"), "06:00");
    await user.clear(within(dialog).getByLabelText("Send to"));
    await user.type(within(dialog).getByLabelText("Send to"), "data@example.com");
    await user.click(within(dialog).getByRole("button", { name: "Create alert" }));
    expect((await within(dialog).findByRole("alert", undefined, LONG)).textContent).toContain("The server did not accept this condition.");
    expect(server.schedules).toHaveLength(0);
  });
});

describe("dbt alert helpers", () => {
  it("builds the body: seconds, cron and a threshold only for build time", () => {
    const d = { ...defaultDraft("build_time_above", null, "a@b.co"), thresholdPct: "150", checkEvery: "1h", quiet: "24h" };
    const body = buildDbtAlert(d, { projectId: "p1", environmentId: "e1", nodeName: null, timezone: "UTC" });
    expect(body.crontab).toBe("0 * * * *");
    expect(body.grace_period_s).toBe(86400);
    expect(body.dbt_condition).toMatchObject({ kind: "build_time_above", threshold_pct: 150, scope: { kind: "project", value: null } });
    expect(buildDbtAlert({ ...d, kind: "node_failed" }, { projectId: "p1", environmentId: "e1", nodeName: null, timezone: "UTC" }).dbt_condition?.threshold_pct).toBeNull();
  });

  it("refuses an empty address, an empty tag and a limit out of range", () => {
    expect(draftProblem({ ...defaultDraft("node_failed", null, ""), emails: "" })).toMatch(/email/);
    expect(draftProblem({ ...defaultDraft("node_failed", null, "a@b.co"), scopeKind: "tag", scopeValue: " " })).toMatch(/tag/);
    expect(draftProblem({ ...defaultDraft("build_time_above", null, "a@b.co"), thresholdPct: "5" })).toMatch(/10 to 1000/);
    expect(draftProblem(defaultDraft("node_failed", null, "a@b.co"))).toBeNull();
  });

  it("reads a condition and the diff summary back in words", () => {
    expect(conditionLine({ kind: "build_time_above", project_id: "p", environment_id: "e", scope: { kind: "node", value: "model.shop.orders" }, threshold_pct: 200 })).toBe("Build time is above 200% of the 14-day median on orders");
    expect(dataDiffSummaryLine({ compared: 1, changed: 0, skipped: 0 })).toBe("1 model compared · 0 changed · 0 skipped");
    expect(dataDiffPlanLine({ changed: 1, models: [] } as never)).toBe("Data diff: 1 model changed");
  });

  it("builds a deadline alert with no threshold_pct, and omits deadline for other kinds", () => {
    const d = defaultDraft("deadline_missed", null, "a@b.co");
    expect(d.quiet).toBe("4h");
    expect(d.timezone).toBe(Intl.DateTimeFormat().resolvedOptions().timeZone);
    const body = buildDbtAlert(
      { ...d, scopeKind: "pipeline", scopeValue: "daily_sales", finishBy: "06:00", timezone: "Asia/Bangkok" },
      { projectId: "p1", environmentId: "e1", nodeName: null, timezone: "UTC" },
    );
    expect(body.grace_period_s).toBe(14400);
    expect(body.dbt_condition).toEqual({
      kind: "deadline_missed",
      project_id: "p1",
      environment_id: "e1",
      scope: { kind: "pipeline", value: "daily_sales" },
      deadline: { finish_by: "06:00", timezone: "Asia/Bangkok" },
      send_resolved: true,
    });
    const other = buildDbtAlert(
      { ...d, kind: "pipeline_failed", scopeKind: "pipeline", scopeValue: "daily_sales", finishBy: "06:00", timezone: "Asia/Bangkok" },
      { projectId: "p1", environmentId: "e1", nodeName: null, timezone: "UTC" },
    );
    expect("deadline" in other.dbt_condition!).toBe(false);
  });

  it("refuses an empty/zero Finish by, a missing pipeline and a bad deadline shape", () => {
    const base = { ...defaultDraft("deadline_missed", null, "a@b.co"), scopeKind: "pipeline" as const, scopeValue: "daily_sales", finishBy: "06:00", timezone: "Asia/Bangkok" };
    expect(draftProblem({ ...base, scopeValue: " " })).toMatch(/pipeline/i);
    expect(draftProblem({ ...base, finishBy: "" })).toMatch(/finish/i);
    expect(draftProblem({ ...base, finishBy: "00:00" })).toMatch(/00:01/);
    expect(draftProblem({ ...base, finishBy: "24:00" })).toMatch(/00:01/);
    expect(draftProblem(base)).toBeNull();

    const cond = { kind: "deadline_missed" as const, project_id: "p", environment_id: "e", scope: { kind: "pipeline" as const, value: "daily_sales" }, deadline: { finish_by: "06:00", timezone: "Asia/Bangkok" }, send_resolved: true };
    expect(conditionProblem(cond)).toBeNull();
    expect(conditionProblem({ ...cond, deadline: { finish_by: "00:00", timezone: "Asia/Bangkok" } })).toMatch(/00:01/);
    expect(conditionProblem({ ...cond, deadline: { finish_by: "06:00", timezone: "Not/AZone" } })).toMatch(/time zone/i);
    expect(conditionProblem({ ...cond, deadline: undefined })).toMatch(/deadline|finish/i);
    expect(conditionProblem({ ...cond, kind: "pipeline_failed" } as never)).toMatch(/deadline/i);
    expect(conditionProblem({ ...cond, threshold_pct: 200 })).toMatch(/limit|threshold/i);
    expect(conditionLine(cond)).toBe("daily_sales must finish by 06:00 (Asia/Bangkok)");
  });
});
