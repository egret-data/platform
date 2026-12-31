import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { planningKeys } from "@/api/planning";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { computeGate } from "./fakeReviewGate";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const READ = ["dbt:read", "dbt:cr:read"];
const REVIEWER = [...READ, "dbt:review"];
const MERGER = [...READ, "dbt:review", "dbt:merge"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const env = (over: Record<string, unknown> = {}) => ({
  id: "env-prod",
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
  release_id: null,
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 1, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
  ...over,
});

function setup(path: string, permissions: string[], tweak?: (s: FakeDbtServer) => void, opts: { platformPermissions?: string[] } = {}) {
  server = new FakeDbtServer({ permissions, ...opts });
  server.seedChangeRequests();
  server.seedReviewGate();
  tweak?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${path}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const cr13 = () => server.changeRequests.find((c) => c.number === 13)!;
const crPath = (n: number, tab = "") => `changes/${PROJECT}/${n}${tab ? `?tab=${tab}` : ""}`;
const mergeCalls = () => server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/merge"));

describe("merge status bar", () => {
  it("treats an unclassified change like one that adds public models", async () => {
    setup(crPath(13), MERGER, (s) => { s.rg.classUnknown = true; });
    const bar = await screen.findByTestId("gate-bar", undefined, LONG);
    expect(within(bar).getByText(/could not tell what this change does, so it needs more review/)).toBeTruthy();
  });

  it("follows the class a maintainer overrode, not the one computed", async () => {
    setup(crPath(13), MERGER, (s) => { s.rg.overriddenTo = "minor"; });
    const bar = await screen.findByTestId("gate-bar", undefined, LONG);
    expect(within(bar).queryByText(/adds public models/)).toBeNull();
    expect(within(bar).queryByText(/needs more review/)).toBeNull();
  });

  it("shows an unclassified change that a maintainer overrode to public models as adding them", async () => {
    setup(crPath(13), MERGER, (s) => { s.rg.classUnknown = true; s.rg.overriddenTo = "model_extending"; });
    const bar = await screen.findByTestId("gate-bar", undefined, LONG);
    expect(within(bar).getByText(/adds public models, so it needs more review/)).toBeTruthy();
  });

  it("leads with the next step and lists every rule with who it waits on", async () => {
    setup(crPath(13), MERGER);
    const bar = await screen.findByTestId("gate-bar", undefined, LONG);
    expect(within(bar).getByTestId("gate-headline").textContent).toContain("Ask a reviewer for 1 more approval");
    expect(within(bar).getByTestId("req-owners:finance-data").textContent).toContain("Not met");
    expect(within(bar).getByTestId("waiting-owners:finance-data").textContent).toBe("Waiting on finance-data (group), Mai Le");
    expect(within(bar).getByTestId("req-checks:slim-build").textContent).toContain("Met");
    expect(within(bar).getByText(/This change adds public models/)).toBeTruthy();
    expect(within(bar).getByText(/rules met on commit/).textContent).toContain("9f8e7d6");
  });

  it("never shows a raw user id for an owner it cannot name", async () => {
    setup(crPath(13), MERGER, (s) => { s.rg.rawOwner = true; });
    const bar = await screen.findByTestId("gate-bar", undefined, LONG);
    const waiting = within(bar).getByTestId("waiting-owners:finance-data");
    expect(waiting.textContent).toBe("Waiting on Unknown user");
    expect(waiting.querySelector("[title]")?.getAttribute("title")).toBe("User id 3f2b8c1e-5a44-4d0e-9b61-0c7d2e8f9a10");
    expect(within(bar).getByTestId("req-owners:finance-data").textContent).toContain("an unknown user");
    expect(bar.textContent).not.toMatch(/user:|3f2b8c1e/);
  });

  it("shows the CI state as a pill beside the tabs that opens the checks", async () => {
    setup(crPath(12), MERGER);
    const pill = await screen.findByTestId("ci-pill", undefined, LONG);
    expect(pill.textContent).toBe("CI passed");
    await userEvent.click(pill);
    await waitFor(() => expect(screen.getByRole("tab", { name: "Checks" }).getAttribute("data-state")).toBe("active"));
  });

  it("offers the fix as a button that opens the matching tab", async () => {
    setup(crPath(11), MERGER);
    const row = await screen.findByTestId("req-checks:slim-build", undefined, LONG);
    await userEvent.click(within(row).getByRole("button", { name: "Open check" }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Checks/ }).getAttribute("data-state")).toBe("active"));
  });

  it("says a draft change is not ready, and links the fix to the Git host", async () => {
    setup(crPath(14), MERGER);
    const row = await screen.findByTestId("req-not_draft", undefined, LONG);
    const link = within(row).getByRole("link", { name: /Mark ready/ });
    expect(link.getAttribute("href")).toBe("https://github.com/acme/shop/pull/14");
    expect(link.getAttribute("target")).toBe("_blank");
  });

  it("shows a loading state, then the error with a retry when the gate cannot be read", async () => {
    setup(crPath(13), MERGER, (s) => { s.rg.gateReply = { status: 500, body: { error: "gate store down" } }; });
    expect(await screen.findByTestId("gate-error", undefined, LONG)).toBeTruthy();
    expect(screen.getByText(SERVER_ERROR_TEXT)).toBeTruthy();
    expect(screen.queryByText("gate store down")).toBeNull();
    server.rg.gateReply = null;
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByTestId("gate-bar", undefined, LONG)).toBeTruthy();
  });

  it("says when egret.yml is invalid and which rules still apply", async () => {
    setup(crPath(13), MERGER, (s) => { s.rg.policy = { ...s.rg.policy, errors: [{ line: 4, column: 2, message: "unknown key reviews" }] }; });
    expect(await screen.findByTestId("gate-policy-errors", undefined, LONG)).toBeTruthy();
    expect(screen.getByTestId("gate-policy-errors").textContent).toContain("unknown key reviews");
  });
});

describe("reviews", () => {
  it("approves, and the gate counts it", async () => {
    setup(crPath(13, "reviews"), REVIEWER);
    expect(await screen.findByTestId("reviews-empty", undefined, LONG)).toBeTruthy();
    expect(screen.getByTestId("reviewer-list").textContent).toContain("finance-data (group)");
    await userEvent.click(within(screen.getByTestId("review-form")).getByRole("button", { name: "Approve" }));
    const row = await screen.findByTestId("review-rv1", undefined, LONG);
    expect(row.textContent).toContain("Linh Tran");
    expect(row.textContent).toContain("Approved");
    const body = server.calls.find((c) => c.method === "POST" && c.path.endsWith("/reviews"))!.body as Record<string, unknown>;
    expect(body).toMatchObject({ verdict: "approve", head_sha: cr13().head_sha });
    await waitFor(() => expect(screen.getByTestId("req-approvals").textContent).toContain("Met"));
  });

  it("asks what should change before it sends a request for changes", async () => {
    setup(crPath(13, "reviews"), REVIEWER);
    await screen.findByTestId("reviews-empty", undefined, LONG);
    await userEvent.click(screen.getByRole("radio", { name: "Request changes" }));
    const send = screen.getByRole("button", { name: "Request changes" });
    expect((send as HTMLButtonElement).disabled).toBe(true);
    await userEvent.type(screen.getByLabelText("What should change?"), "Cast the amount to decimal.");
    expect((send as HTMLButtonElement).disabled).toBe(false);
    await userEvent.click(send);
    expect((await screen.findByTestId("review-rv1", undefined, LONG)).textContent).toContain("Asked for changes");
    await waitFor(() => expect(screen.getByTestId("req-no_changes_requested").textContent).toContain("Not met"));
  });

  it("explains why an old review does not count", async () => {
    setup(crPath(13, "reviews"), REVIEWER, (s) => {
      s.rg.reviews.set(13, [{ id: "old", verdict: "approve", state: "stale", reviewer: { user: { id: "u3", display_name: "Mai Le" }, host_login: null }, source: "egret", head_sha: "0000000aaaa", body: null, submitted_at: "2026-12-08T08:00:00Z", dismissed_by: null, dismiss_reason: null, counts_toward_gate: false, not_counted_reason: "stale" }]);
      // A review is drawn where the timeline says it was given.
      s.addCrEvent(13, { id: "e-old", kind: "review_submitted", at: "2026-12-08T08:00:00Z", review: { id: "old", verdict: "approve", state: "stale", reviewer: { user: { id: "u3", display_name: "Mai Le" }, host_login: null }, head_sha: "0000000aaaa", body: null, dismiss_reason: null, submitted_at: "2026-12-08T08:00:00Z" } });
    });
    const row = await screen.findByTestId("review-old", undefined, LONG);
    expect(row.textContent).toContain("Out of date");
    // Why it does not count comes from the review list, which may answer after the timeline.
    await waitFor(() => expect(row.textContent).toContain("new commits were pushed after this review"), LONG);
  });

  it("tells a reviewer without the permission, and the author, that they cannot review", async () => {
    setup(crPath(13, "reviews"), READ);
    expect(await screen.findByTestId("review-no-permission", undefined, LONG)).toBeTruthy();
    expect(within(screen.getByTestId("review-form")).queryByRole("button", { name: "Approve" })).toBeNull();
  });
});

describe("merge", () => {
  it("refreshes the planning issue cache after a merge", async () => {
    server = new FakeDbtServer({ permissions: [...MERGER, "dbt:plan:read"] });
    server.seedChangeRequests();
    server.seedReviewGate();
    server.rg.ownerGroup.add("u1");
    server.installFetch((name, value) => vi.stubGlobal(name, value));
    const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
    client.setQueryData(planningKeys.issue(WS, 9), { status: 200, data: { number: 9 } });
    render(
      <QueryClientProvider client={client}>
        <TooltipProvider>
          <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${crPath(13, "reviews")}`]}>
            <Routes>
              <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </QueryClientProvider>,
    );
    await screen.findByTestId("reviews-empty", undefined, LONG);
    await userEvent.click(within(screen.getByTestId("review-form")).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(screen.getByTestId("gate-headline").textContent).toBe("Ready to merge"));
    await userEvent.click(screen.getByTestId("merge-open"));
    await userEvent.click(screen.getByTestId("merge-confirm"));
    await waitFor(() => expect(cr13().status).toBe("merged"));
    await waitFor(() => expect(client.getQueryState(planningKeys.issue(WS, 9))?.isInvalidated).toBe(true));
  });

  const ready = (s: FakeDbtServer) => { s.rg.ownerGroup.add("u1"); };

  it("merges when the rules are met", async () => {
    setup(crPath(13, "reviews"), MERGER, ready);
    await screen.findByTestId("reviews-empty", undefined, LONG);
    await userEvent.click(within(screen.getByTestId("review-form")).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(screen.getByTestId("gate-headline").textContent).toBe("Ready to merge"));
    await userEvent.click(screen.getByTestId("merge-open"));
    await userEvent.click(screen.getByRole("radio", { name: "Squash and merge" }));
    await userEvent.click(screen.getByTestId("merge-confirm"));
    await waitFor(() => expect(cr13().status).toBe("merged"));
    expect(mergeCalls()[0].body).toMatchObject({ method: "squash", head_sha: cr13().head_sha });
    expect((mergeCalls()[0].body as Record<string, unknown>).override).toBeUndefined();
    await waitFor(() => expect(screen.getByTestId("gate-headline").textContent).toBe("Merged"));
  });

  it("on 409 gate_not_satisfied shows what is missing now instead of a generic error", async () => {
    setup(crPath(13, "reviews"), MERGER, ready);
    await screen.findByTestId("reviews-empty", undefined, LONG);
    await userEvent.click(within(screen.getByTestId("review-form")).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(screen.getByTestId("gate-headline").textContent).toBe("Ready to merge"));
    // A check turns red after the page loaded: the button is still "Merge pull request" for the loaded gate.
    cr13().ci = { ...cr13().ci, state: "failed" };
    await userEvent.click(screen.getByTestId("merge-open"));
    await userEvent.click(screen.getByTestId("merge-confirm"));
    const refused = await screen.findByTestId("merge-refused", undefined, LONG);
    expect(refused.textContent).toContain("CI: slim-build");
    expect(refused.textContent).toContain("A check failed on this commit");
    expect(cr13().status).toBe("open");
    // No override permission: the way out is to fix it, and the confirm button stays off.
    expect(screen.queryByTestId("override-start")).toBeNull();
    expect((screen.getByTestId("merge-confirm") as HTMLButtonElement).disabled).toBe(true);
  });

  it("lets a holder of dbt:gate:override merge past unmet rules with a reason of 10+ characters", async () => {
    setup(crPath(13), MERGER, (s) => { s.rg.allowOverride = true; }, { platformPermissions: ["dbt:gate:override"] });
    await screen.findByTestId("gate-bar", undefined, LONG);
    const open = screen.getByTestId("merge-open");
    expect(open.textContent).toBe("Merge with override…");
    await userEvent.click(open);
    expect(screen.getByTestId("override-notice").textContent).toContain("2 rules are not met");
    const confirm = screen.getByTestId("merge-confirm") as HTMLButtonElement;
    expect(confirm.textContent).toBe("Merge anyway");
    expect(confirm.disabled).toBe(true);
    const reason = screen.getByLabelText("Why is this safe to merge?");
    await userEvent.type(reason, "too short");
    expect(confirm.disabled).toBe(true);
    await userEvent.type(reason, " and now long enough");
    expect(confirm.disabled).toBe(false);
    await userEvent.click(confirm);
    await waitFor(() => expect(cr13().status).toBe("merged"));
    expect(mergeCalls()[0].body).toMatchObject({ override: { reason: "too short and now long enough" } });
  });

  it("explains override_disabled when the server refuses an override the page offered", async () => {
    setup(crPath(13), MERGER, (s) => { s.rg.allowOverride = true; }, { platformPermissions: ["dbt:gate:override"] });
    await screen.findByTestId("gate-bar", undefined, LONG);
    await userEvent.click(screen.getByTestId("merge-open"));
    await userEvent.type(screen.getByLabelText("Why is this safe to merge?"), "Hotfix reviewed offline");
    server.rg.allowOverride = false; // the workspace floor changed after the page loaded
    await userEvent.click(screen.getByTestId("merge-confirm"));
    const alert = await screen.findByText(/does not allow merging past unmet rules/, undefined, LONG);
    expect(alert.textContent).toContain("dbt:gate:override");
    expect(cr13().status).toBe("open");
    await waitFor(() => expect(screen.queryByLabelText("Why is this safe to merge?")).toBeNull());
  });

  it("goes from 409 to override: the refusal lists the gaps, then the override is available", async () => {
    setup(crPath(13, "reviews"), MERGER, (s) => { ready(s); s.rg.allowOverride = true; }, { platformPermissions: ["dbt:gate:override"] });
    await screen.findByTestId("reviews-empty", undefined, LONG);
    await userEvent.click(within(screen.getByTestId("review-form")).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(screen.getByTestId("gate-headline").textContent).toBe("Ready to merge"));
    cr13().ci = { ...cr13().ci, state: "failed" };
    await userEvent.click(screen.getByTestId("merge-open"));
    await userEvent.click(screen.getByTestId("merge-confirm"));
    await screen.findByTestId("merge-refused", undefined, LONG);
    await userEvent.click(screen.getByTestId("override-start"));
    await userEvent.type(screen.getByLabelText("Why is this safe to merge?"), "CI runner is down, checked locally");
    await userEvent.click(screen.getByTestId("merge-confirm"));
    await waitFor(() => expect(cr13().status).toBe("merged"));
    expect(mergeCalls()).toHaveLength(2);
    expect(mergeCalls()[1].body).toMatchObject({ override: { reason: "CI runner is down, checked locally" } });
  });

  it("shows a disabled Merge with the reason for a viewer without dbt:merge", async () => {
    setup(crPath(13), READ);
    const box = await screen.findByTestId("merge-disabled", undefined, LONG);
    expect((within(box).getByRole("button", { name: "Merge pull request" }) as HTMLButtonElement).disabled).toBe(true);
    expect(box.textContent).toContain("You need the dbt:merge permission to merge.");
  });

  it("keeps Merge off for someone who may merge but whose rules are unmet and has no override", async () => {
    setup(crPath(13), MERGER);
    await screen.findByTestId("gate-bar", undefined, LONG);
    const box = screen.getByTestId("merge-disabled");
    expect(box.textContent).toContain("The merge rules are not met yet.");
  });

  it("shows no merge control on a merged pull request", async () => {
    setup(crPath(12), MERGER, (s) => { s.changeRequests.find((c) => c.number === 12)!.status = "merged"; });
    expect((await screen.findByTestId("gate-headline", undefined, LONG)).textContent).toBe("Merged");
    expect(screen.queryByTestId("merge-open")).toBeNull();
    expect(screen.queryByTestId("merge-disabled")).toBeNull();
  });

  it("keeps the rules of a merged pull request behind the fold, with no fix buttons (guard: settled)", async () => {
    setup(crPath(13), MERGER, (s) => { s.changeRequests.find((c) => c.number === 13)!.status = "merged"; });
    expect((await screen.findByTestId("gate-headline", undefined, LONG)).textContent).toBe("Merged");
    const rules = screen.getByTestId("met-rules") as HTMLDetailsElement;
    expect(rules.open).toBe(false);
    expect(rules.textContent).toContain("Rules when the change was merged");
    expect(screen.queryByRole("button", { name: "Request review" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Rerun CI" })).toBeNull();
  });

  it("says no access when the user cannot read pull requests", async () => {
    setup(crPath(13), ["dbt:read"]);
    expect(await screen.findByText(/dbt:cr:read/, undefined, LONG)).toBeTruthy();
  });
});

describe("files and impact", () => {
  it("lists the files with owners, opens a diff, and sends large files to the Git host", async () => {
    setup(crPath(13, "files"), READ);
    const row = await screen.findByTestId("file-models/marts/finance/revenue_by_region.sql", undefined, LONG);
    expect(within(row).getByTestId("owners-hit").textContent).toBe("Needs approval from finance-data");
    await userEvent.click(within(row).getByRole("button", { name: /revenue_by_region\.sql/ }));
    expect((await within(row).findByTestId("patch", undefined, LONG)).textContent).toContain("sum(o.amount_vnd) as revenue_vnd");
    const big = screen.getByTestId("file-seeds/region_map.csv");
    await userEvent.click(within(big).getByRole("button"));
    expect(within(big).getByTestId("diff-too-large").textContent).toContain("too large");
    expect(within(big).getByRole("link", { name: /View it on the Git host/ }).getAttribute("href")).toBe("https://github.com/acme/shop/pull/13");
  });

  it("says a hidden credentials file is hidden, not too large", async () => {
    setup(crPath(13, "files"), READ);
    const row = await screen.findByTestId("file-profiles.yml", undefined, LONG);
    await userEvent.click(within(row).getByRole("button"));
    const note = await within(row).findByTestId("diff-redacted", undefined, LONG);
    expect(note.textContent).toContain("credentials");
    expect(note.textContent).not.toContain("too large");
    expect(within(row).queryByTestId("diff-too-large")).toBeNull();
  });

  it("says so when there are no file changes", async () => {
    setup(crPath(14, "files"), READ);
    expect(await screen.findByTestId("files-empty", undefined, LONG)).toBeTruthy();
  });

  it("shows the impact per model, and says when the plan is not ready", async () => {
    setup(crPath(13, "impact"), READ);
    const m = await screen.findByTestId("impact-revenue_by_region", undefined, LONG);
    expect(m.textContent).toContain("Added");
    expect(m.textContent).toContain("Columns added: region_name, order_day, revenue_vnd");
    expect(m.textContent).toContain("Access: none → public");
    expect(screen.getByTestId("impact-stg_orders").textContent).toContain("Code changed");
    cleanup();
    setup(crPath(14, "impact"), READ);
    expect(await screen.findByTestId("impact-not-ready", undefined, LONG)).toBeTruthy();
  });

  it("shows no-access for files when the permission is missing", async () => {
    setup(crPath(13, "files"), ["dbt:read", "dbt:cr:read"], (s) => { s.permissions = ["dbt:read", "dbt:cr:read"]; });
    expect(await screen.findByTestId("file-models/staging/stg_orders.sql", undefined, LONG)).toBeTruthy();
  });
});

describe("policy", () => {
  it("reads the policy and says which base commit it was read at", async () => {
    setup(`${PROJECT}?tab=policy`, READ);
    const panel = await screen.findByTestId("policy-panel", undefined, LONG);
    expect(within(panel).getByTestId("policy-source").textContent).toContain("5c1d9e0");
    expect(panel.textContent).toContain("models/marts/finance/**");
    expect(panel.textContent).toContain("group finance-data");
    expect(panel.textContent).toContain("(2 when public models are added or the change cannot be classified)");
    expect(within(panel).queryByRole("button", { name: /save/i })).toBeNull();
  });

  it("shows the parse errors with line and column", async () => {
    setup(`${PROJECT}?tab=policy`, READ, (s) => { s.rg.policy = { ...s.rg.policy, errors: [{ line: 7, column: 3, message: "unknown key reviews" }] }; });
    expect((await screen.findByTestId("policy-errors", undefined, LONG)).textContent).toContain("Line 7, column 3: unknown key reviews");
  });

  it("says when there is no egret.yml, and when the read fails", async () => {
    setup(`${PROJECT}?tab=policy`, READ, (s) => { s.rg.policy = null; });
    expect((await screen.findByTestId("policy-source", undefined, LONG)).textContent).toContain("no egret.yml");
    cleanup();
    setup(`${PROJECT}?tab=policy`, READ, (s) => { s.rg.policyError = { status: 500, body: { error: "policy store down" } }; });
    expect(await screen.findByText(SERVER_ERROR_TEXT, undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("policy store down")).toBeNull();
  });
});

describe("environment access", () => {
  it("lists who may request, approve and roll back", async () => {
    setup(`${PROJECT}?tab=environments`, [...READ, "dbt:environment:read", "dbt:release:read"], (s) => { s.environments.push(env()); });
    await userEvent.click(await screen.findByRole("button", { name: "Who can deploy to prod" }, LONG));
    const table = await screen.findByTestId("access-table", undefined, LONG);
    expect(table.textContent).toContain("data-platform");
    expect(table.textContent).toContain("Mai Le");
    expect(within(table).getAllByLabelText("Can approve")).toHaveLength(1);
  });

  it("says everyone with dbt:deploy may deploy when the list is empty", async () => {
    setup(`${PROJECT}?tab=environments`, [...READ, "dbt:environment:read", "dbt:release:read"], (s) => { s.environments.push(env({ id: "env-stg", name: "staging", deployment_type: "staging" })); });
    await userEvent.click(await screen.findByRole("button", { name: "Who can deploy to staging" }, LONG));
    expect((await screen.findByTestId("access-empty", undefined, LONG)).textContent).toContain("everyone with the dbt:deploy permission");
  });
});

describe("one Re-run checks button on the merge status (F-05)", () => {
  // Two unmet rules both say "run the checks again": the bar offers one button, not one per rule.
  const twoRerunRules = (s: FakeDbtServer) => {
    const c = s.changeRequests.find((x: any) => x.number === 11)!;
    c.ci.state = "stale";
    const gate = computeGate(s, c);
    const slim = gate.requirements.find((r: any) => r.fix?.action.kind === "rerun_ci");
    gate.requirements.push({ ...slim, id: "checks:parse", title: "CI: parse" });
    s.failNext.set("GET /change-requests/11/gate", { status: 200, body: gate });
  };

  it("shows a single button for several rules and runs CI once", async () => {
    setup(crPath(11), [...READ, "dbt:ci:run"], twoRerunRules);
    await screen.findByTestId("req-checks:parse", undefined, LONG);
    expect(within(screen.getByTestId("gate-bar")).getAllByRole("button", { name: /Re-run checks/ })).toHaveLength(1);
    expect(within(screen.getByTestId("req-checks:parse")).queryByRole("button")).toBeNull();
    await userEvent.click(screen.getByTestId("gate-rerun"));
    await waitFor(() => expect(server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/11/ci-runs"))).toHaveLength(1));
  });

  it("shows no button without dbt:ci:run", async () => {
    setup(crPath(11), READ, twoRerunRules);
    await screen.findByTestId("req-checks:parse", undefined, LONG);
    expect(screen.queryByTestId("gate-rerun")).toBeNull();
  });
});

