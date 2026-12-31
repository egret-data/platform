import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import DbtHome from "@/routes/dbt/DbtHome";
import { CreateChangeRequestDialog } from "@/components/dbt/changes/CreateChangeRequestDialog";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const ALL = ["dbt:read", "dbt:manage", "dbt:develop", "dbt:cr:read", "dbt:cr:create", "dbt:ci:run", "dbt:ci:preview"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function setup(path: string, permissions: string[] = ALL, tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.seedChangeRequests();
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
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("Pull requests page", () => {
  const row = (n: number) => screen.getByTestId(`cr-row-${n}`);
  const where = () => decodeURIComponent(screen.getByTestId("where").textContent!.replace(/\+/g, " "));

  it("lists the open requests of the workspace with counts, review, CI and issue keys", async () => {
    setup("changes", [...ALL, "dbt:plan:read"], (s) => {
      Object.assign(s.changeRequests[0], { review: "approved", issues: [{ number: 9, key: "EG-9", title: "Orders" }] });
      s.changeRequests[1].review = "required";
    });
    expect(await screen.findByText("Add orders_daily model", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("Drop unused staging models")).toBeNull();
    expect(within(row(12)).getByText(/Approved/)).toBeTruthy();
    expect(within(row(12)).getByRole("link", { name: "EG-9" })).toBeTruthy();
    expect(within(row(11)).getByText(/Review required/)).toBeTruthy();
    expect(within(row(11)).getByRole("img", { name: "CI failed" })).toBeTruthy();
    expect(within(row(11)).queryByText(/shop/)).toBeNull();
    expect(screen.getByRole("button", { name: "Open 2" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Closed 2" })).toBeTruthy();
    expect(where()).toContain("q=is:open");
    expect(server.calls.some((c) => /\/projects\/[^/]+\/change-requests$/.test(c.path))).toBe(false);
  });

  it("names the project on the row only when there are several", async () => {
    setup("changes", ALL, (s) => {
      s.moreProjects = [{ id: "p2", name: "ops" }];
    });
    await screen.findByText("Add orders_daily model", undefined, LONG);
    await waitFor(() => expect(within(row(12)).getByText(/shop/)).toBeTruthy());
  });

  it("puts merged under Closed, with Merged as a filter there", async () => {
    setup("changes");
    await screen.findByText("Add orders_daily model", undefined, LONG);
    expect(screen.queryByRole("button", { name: "Merged" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Closed 2" }));
    expect(await screen.findByText("Try incremental orders")).toBeTruthy();
    expect(screen.getByText("Drop unused staging models")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Merged" }));
    await waitFor(() => expect(screen.queryByText("Try incremental orders")).toBeNull());
    expect(where()).toContain("q=is:merged");
    await userEvent.click(screen.getByRole("button", { name: "Merged" }));
    expect(await screen.findByText("Try incremental orders")).toBeTruthy();
  });

  it("keeps the other terms when switching between Open and Closed", async () => {
    setup("changes?q=is:open orders");
    await screen.findByText("Add orders_daily model", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: /^Closed/ }));
    expect(await screen.findByText("Try incremental orders")).toBeTruthy();
    expect(where()).toContain("q=is:closed orders");
    expect(screen.queryByText("Drop unused staging models")).toBeNull();
  });

  it("filters my requests with Mine", async () => {
    setup("changes");
    await screen.findByText("Add orders_daily model", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Mine" }));
    await waitFor(() => expect(screen.queryByText("Rename customer_id to account_id")).toBeNull());
    expect(where()).toContain("author:@me");
  });

  it.each([
    ["changes?status=merged&mine=1", "q=is:merged author:@me"],
    ["changes?status=closed", "q=is:closed"],
    ["changes?branch=fix/account-id", "q=is:open head:fix/account-id"],
    ["changes?project=p1", "q=is:open project:shop"],
  ])("keeps the old address %s working", async (path, q) => {
    setup(path);
    await waitFor(() => expect(where()).toContain(q), LONG);
  });

  it("says a bad search under the box and keeps the last list", async () => {
    setup("changes");
    await screen.findByText("Add orders_daily model", undefined, LONG);
    const box = screen.getByRole("textbox", { name: "Search" });
    await userEvent.clear(box);
    await userEvent.type(box, "review:maybe{Enter}");
    expect((await screen.findByRole("alert")).textContent).toContain("review:maybe");
    expect(screen.getByText("Add orders_daily model")).toBeTruthy();
  });

  it("offers Clear filters when a search finds nothing", async () => {
    setup("changes?q=is:open zzz");
    await userEvent.click(await screen.findByRole("button", { name: "Clear filters" }, LONG));
    expect(await screen.findByText("Add orders_daily model")).toBeTruthy();
  });

  it("focuses the search box on /", async () => {
    setup("changes");
    await screen.findByText("Add orders_daily model", undefined, LONG);
    await userEvent.keyboard("/");
    expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "Search" }));
  });

  it("says why when the user may not read pull requests (guard: dbt:cr:read)", async () => {
    setup("changes", ["dbt:read"]);
    expect(await screen.findByText(/dbt:cr:read/, undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("Add orders_daily model")).toBeNull();
  });
});

describe("New pull request from the list", () => {
  async function openDialog(permissions = ALL, tweak?: (s: FakeDbtServer) => void) {
    setup("changes", permissions, tweak);
    await screen.findByText("Add orders_daily model", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "New pull request" }));
    return within(await screen.findByRole("dialog"));
  }

  it("picks a branch by search, fills the title from it and opens the new request", async () => {
    const dialog = await openDialog(ALL, (s) => {
      s.remoteBranches.add("feature/new-thing");
      s.remoteBranches.add("fix/other");
    });
    expect((dialog.getByLabelText("Base branch") as HTMLInputElement).value).toBe("main");
    await userEvent.type(await dialog.findByRole("textbox", { name: "Branch to merge" }), "feat");
    await waitFor(() => expect(screen.queryByRole("button", { name: "fix/other" })).toBeNull());
    await userEvent.click(await screen.findByRole("button", { name: "feature/new-thing" }));
    expect((dialog.getByLabelText("Title") as HTMLInputElement).value).toBe("feature new thing");
    await userEvent.click(dialog.getByRole("button", { name: "Create pull request" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toContain("/changes/p1/13"), LONG);
  });

  it("says in one sentence that there is no branch to merge", async () => {
    const dialog = await openDialog();
    expect(await dialog.findByText("shop has no branch besides main. Push one from Studio first.")).toBeTruthy();
  });

  it("says in one sentence that the right is missing", async () => {
    const dialog = await openDialog(["dbt:read", "dbt:cr:read"]);
    expect(dialog.getByText("You need the dbt:cr:create permission to open a pull request.")).toBeTruthy();
    expect(dialog.queryByLabelText("Title")).toBeNull();
  });

  it("says in one sentence that there is no GitHub connection", async () => {
    const dialog = await openDialog(ALL, (s) => {
      s.gitHost = null;
    });
    expect(await dialog.findByText("Pull requests need a GitHub connection. shop has none.")).toBeTruthy();
  });

  it("with the head filled in (issue, Studio) shows no branch picker", async () => {
    server = new FakeDbtServer({ permissions: ALL });
    server.seedChangeRequests();
    server.installFetch((name, value) => vi.stubGlobal(name, value));
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={client}>
        <CreateChangeRequestDialog ws={WS} projectId={PROJECT} branch="eg-9-orders" defaultBase="main" initialDescription="Closes EG-9" open onOpenChange={() => {}} onCreated={() => {}} canPush={false} />
      </QueryClientProvider>,
    );
    expect((screen.getByLabelText(/Description/) as HTMLTextAreaElement).value).toBe("Closes EG-9");
    expect(screen.queryByRole("textbox", { name: "Branch to merge" })).toBeNull();
    expect(server.calls.some((c) => c.path.endsWith("/branches"))).toBe(false);
  });
});

describe("Pull request page", () => {
  it("shows the overview with its timeline, the CI schema and a link to the host", async () => {
    setup("changes/p1/12");
    expect(await screen.findByRole("heading", { level: 1, name: "Add orders_daily model #12" }, undefined, LONG)).toBeTruthy();
    const timeline = within(screen.getByTestId("cr-timeline"));
    expect(timeline.getByText(/opened this pull request|^Opened$/i)).toBeTruthy();
    expect(timeline.getByText("New commit pushed (a1b2c3d)")).toBeTruthy();
    expect(within(screen.getByTestId("cr-schema")).getByText("ci_cr12")).toBeTruthy();
    const link = screen.getByRole("link", { name: /View on GitHub/ });
    expect(link.getAttribute("href")).toBe("https://github.com/acme/shop/pull/12");
  });

  it("does not follow a host link that is not http(s) (guard: safeHostUrl)", async () => {
    setup("changes/p1/12", ALL, (s) => {
      s.changeRequests[0].host.url = "javascript:alert(1)";
    });
    await screen.findByRole("heading", { level: 1, name: "Add orders_daily model #12" }, undefined, LONG);
    expect(screen.queryByRole("link", { name: /View on/ })).toBeNull();
  });

  it("lists the five checks, opens a log, and re-runs", async () => {
    setup("changes/p1/11?tab=checks");
    const list = await screen.findByTestId("ci-checks", undefined, LONG);
    const items = within(list).getAllByRole("listitem");
    expect(items.map((li) => li.getAttribute("data-testid"))).toEqual(["parse", "lint", "impact", "slim-build", "tests"].map((n) => `ci-check-${n}`));
    expect(within(screen.getByTestId("ci-check-slim-build")).getByText("Failed")).toBeTruthy();
    await userEvent.click(within(screen.getByTestId("ci-check-slim-build")).getByRole("button", { name: /Slim build/ }));
    const log = (await screen.findByRole("textbox", { name: "Slim build log" })) as HTMLTextAreaElement;
    expect(log.value).toContain('column "customer_id" does not exist');
    // The Checks tab's own button; the gate bar has a second one for the same failed check (F-05).
    await userEvent.click(screen.getAllByRole("button", { name: /Re-run checks/ }).find((b) => b.dataset.testid !== "gate-rerun")!);
    await waitFor(() => expect(server.calls.some((c) => c.method === "POST" && c.path.endsWith("/12/ci-runs") === false && c.path.endsWith("/11/ci-runs"))).toBe(true));
  });

  // F-05 (#1158): the gate bar has one "Re-run checks" button instead of a "Rerun CI" beside every failed check.
  it("offers one Re-run checks on the gate bar for a failed check, and only with dbt:ci:run", async () => {
    setup("changes/p1/11");
    expect(await screen.findByTestId("gate-rerun", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Rerun CI" })).toBeNull();
    cleanup();
    setup("changes/p1/11", ["dbt:read", "dbt:cr:read"]);
    await screen.findAllByText(/slim-build|Open the failed check/i, undefined, LONG);
    expect(screen.queryByTestId("gate-rerun")).toBeNull();
  });

  it("hides Re-run and Cancel without dbt:ci:run (guard: viewer_can.rerun_ci)", async () => {
    setup("changes/p1/11?tab=checks", ["dbt:read", "dbt:cr:read"]);
    await screen.findByTestId("ci-checks", undefined, LONG);
    expect(screen.queryByRole("button", { name: /Re-run checks/ })).toBeNull();
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
  });

  it("shows the plan: counts, models, downstream and exposures", async () => {
    setup("changes/p1/12?tab=plan");
    expect(await screen.findByTestId("plan-added", undefined, LONG)).toBeTruthy();
    expect(screen.getByTestId("plan-added").textContent).toBe("1");
    expect(screen.getByTestId("plan-modified").textContent).toBe("2");
    expect(screen.getByTestId("plan-breaking").textContent).toBe("1");
    expect(screen.getByTestId("plan-unknown").textContent).toBe("1");
    expect(screen.getByText("Column customer_id removed")).toBeTruthy();
    expect(screen.getByText("orders_weekly")).toBeTruthy();
    expect(screen.getByText("finance_dashboard")).toBeTruthy();
  });

  it("hides the cost section while cost_estimate is null, shows it once there is one (guard: cost_estimate)", async () => {
    setup("changes/p1/12?tab=plan");
    await screen.findByTestId("plan-added", undefined, LONG);
    expect(screen.queryByTestId("plan-cost")).toBeNull();
    expect(screen.queryByText(/cost/i)).toBeNull();
    cleanup();
    setup("changes/p1/12?tab=plan", ALL, (s) => {
      s.plans.get(12)!.cost_estimate = { credits: 3 };
    });
    expect(await screen.findByTestId("plan-cost", undefined, LONG)).toBeTruthy();
  });

  it("says the plan is not ready in words", async () => {
    setup("changes/p1/12?tab=plan", ALL, (s) => s.plans.delete(12));
    expect(await screen.findByText(/The plan is ready after CI passes/, undefined, LONG)).toBeTruthy();
  });

  it("says CI failed, not 'wait', when the plan is missing because CI failed (guard: ci.state)", async () => {
    // CR 11 has a failed CI run; the server has no plan for it.
    setup("changes/p1/11?tab=plan", ALL, (s) => s.plans.delete(11));
    const box = await screen.findByTestId("plan-ci-ended", undefined, LONG);
    expect(box.textContent).toContain("CI failed, so there is no plan yet. Fix the errors, then re-run the checks.");
    expect(screen.queryByText(/wait for CI/i)).toBeNull();
    await userEvent.click(within(box).getByRole("button", { name: "Open checks" }));
    expect(screen.getByTestId("where").textContent).toContain("tab=checks");
  });

  it("still says the plan is not ready while CI is running (guard: ci.state)", async () => {
    setup("changes/p1/12?tab=plan", ALL, (s) => {
      s.plans.delete(12);
      const cr = s.changeRequests.find((c) => c.number === 12)!;
      cr.ci.state = "running";
    });
    expect(await screen.findByText(/The plan is ready after CI passes/, undefined, LONG)).toBeTruthy();
    expect(screen.queryByTestId("plan-ci-ended")).toBeNull();
  });

  it("shows Preview only when the server allows it (guard: viewer_can.preview)", async () => {
    setup("changes/p1/12", ["dbt:read", "dbt:cr:read"]);
    await screen.findByRole("heading", { level: 1, name: "Add orders_daily model #12" }, undefined, LONG);
    expect(screen.queryByRole("tab", { name: "Preview" })).toBeNull();
    cleanup();
    setup("changes/p1/12?tab=preview");
    expect(await screen.findByRole("tab", { name: "Preview" }, LONG)).toBeTruthy();
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }));
    expect(await screen.findByText("10432.50")).toBeTruthy();
  });

  it.each([
    ["preview_forbidden", 403, "You don't have read access to this model's published table."],
    ["preview_timeout", 504, "The preview took longer than 30 seconds. Try fewer rows."],
    ["preview_failed", 409, "The engine could not run the preview."],
  ])("says %s in words and keeps the tab (guard: its own message)", async (code, status, text) => {
    setup("changes/p1/12?tab=preview", ALL, (s) => {
      s.previewFailure = { status, code, message: "server detail" };
    });
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }, LONG));
    const alert = await screen.findByTestId("preview-error");
    expect(alert.textContent).toContain(text);
    expect(alert.textContent).not.toContain(code);
    expect(alert.textContent).not.toMatch(/mask|row filter/i);
    expect(screen.getByRole("tab", { name: "Preview" })).toBeTruthy();
  });

  it("offers Try again after a failed preview and shows the rows once it works (guard: retry)", async () => {
    setup("changes/p1/12?tab=preview", ALL, (s) => {
      s.previewFailure = { status: 409, code: "preview_failed", message: "server detail" };
    });
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }, LONG));
    const alert = await screen.findByTestId("preview-error");
    server.previewFailure = null;
    await userEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("10432.50")).toBeTruthy();
    expect(screen.queryByTestId("preview-error")).toBeNull();
  });

  it("does not offer Try again for a refusal (guard: preview_forbidden)", async () => {
    setup("changes/p1/12?tab=preview", ALL, (s) => {
      s.previewFailure = { status: 403, code: "preview_forbidden", message: "server detail" };
    });
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }, LONG));
    const alert = await screen.findByTestId("preview-error");
    expect(within(alert).queryByRole("button", { name: "Try again" })).toBeNull();
  });

  it("hides the Preview tab, with no error, when the server has it switched off (guard: 404 hides the tab)", async () => {
    sessionStorage.clear();
    setup("changes/p1/12?tab=preview", ALL, (s) => {
      s.previewEnabled = false;
    });
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }, LONG));
    await waitFor(() => expect(screen.queryByRole("tab", { name: "Preview" })).toBeNull());
    expect(screen.queryByTestId("preview-error")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    sessionStorage.clear();
  });

  it("keeps the tab and says so when the model was not built, not a switched-off 404 (guard: model_not_built)", async () => {
    sessionStorage.clear();
    setup("changes/p1/12?tab=preview", ALL, (s) => {
      s.plans.get(12)!.models[0].rebuild = false;
    });
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }, LONG));
    const alert = await screen.findByTestId("preview-error");
    expect(alert.textContent).toContain("was not built by CI");
    expect(alert.textContent).not.toContain("model_not_built");
    expect(screen.getByRole("tab", { name: "Preview" })).toBeTruthy();
  });

  it("labels a masked column and says what null means there (guard: masked)", async () => {
    sessionStorage.clear();
    setup("changes/p1/12?tab=preview", ALL, (s) => {
      s.previewMasked = ["revenue"];
    });
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }, LONG));
    const label = await screen.findByTestId("masked-revenue", undefined, LONG);
    expect(label.textContent).toBe("masked");
    expect(label.getAttribute("aria-label")).toContain("shows as null");
    expect(screen.getByTestId("preview-masked-note").textContent).toContain("revenue is masked for you");
    expect(screen.queryByTestId("masked-orders")).toBeNull();
  });

  it("shows no masked label when no column is masked (guard: default false)", async () => {
    sessionStorage.clear();
    setup("changes/p1/12?tab=preview");
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }, LONG));
    await screen.findByText("order_day", undefined, LONG);
    expect(screen.queryByTestId("preview-masked-note")).toBeNull();
    expect(screen.queryByText("masked")).toBeNull();
  });

  it("explains CI not passed (ci_not_ready) and a row count outside 1-100 (guard: limit)", async () => {
    sessionStorage.clear();
    setup("changes/p1/12?tab=preview", ALL, (s) => {
      s.ciRuns = s.ciRuns.filter((r) => r.change_request !== 12);
    });
    await userEvent.click(await screen.findByRole("button", { name: "Show first rows" }, LONG));
    expect((await screen.findByTestId("preview-error")).textContent).toContain("checks have not finished");
    cleanup();
    setup("changes/p1/12?tab=preview");
    const rows = await screen.findByLabelText("Rows", undefined, LONG);
    await userEvent.clear(rows);
    await userEvent.type(rows, "500");
    expect(screen.getByTestId("preview-limit-hint").textContent).toContain("between 1 and 100");
    expect((screen.getByRole("button", { name: "Show first rows" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("closes an open request after a confirmation, and reopens it", async () => {
    setup("changes/p1/12");
    await userEvent.click(await screen.findByRole("button", { name: "Close" }, LONG));
    await userEvent.click(await screen.findByRole("button", { name: "Close pull request" }));
    expect(await screen.findByRole("button", { name: "Reopen" })).toBeTruthy();
    expect(server.changeRequests.find((c) => c.number === 12)!.status).toBe("closed");
  });

  it("answers a missing request in a sentence", async () => {
    setup("changes/p1/99");
    expect(await screen.findByText("This pull request does not exist.", undefined, LONG)).toBeTruthy();
  });
});

const ALL_PLAN = [...ALL, "dbt:plan:read", "dbt:plan:write"];

describe("Linked issues on a pull request", () => {
  const planRef = (n: number, title: string, over: Record<string, unknown> = {}) => ({
    number: n,
    key: `EG-${n}`,
    title,
    state: "open",
    close_reason: null,
    ...over,
  });

  it("shows the development sentence, the linked issues and their links", async () => {
    setup("changes/p1/12", ALL_PLAN, (s) => {
      s.addPlanIssue(9, "Change fct_revenue");
      s.seedPlanLinks(12, [{ issue: planRef(9, "Change fct_revenue") }]);
    });
    expect(await screen.findByText("Successfully merging this pull request may close these issues.", undefined, LONG)).toBeTruthy();
    expect(await screen.findByRole("link", { name: /EG-9 Change fct_revenue/ })).toHaveAttribute(
      "href",
      "/pipelines/acme/issues/EG-9",
    );
  });

  it("a merged pull request shows its closed issues", async () => {
    setup("changes/p1/10", ALL_PLAN, (s) => {
      s.addPlanIssue(7, "Test that revenue is never negative", { state: "closed", close_reason: "completed", status: "done" });
      s.seedPlanLinks(10, [{ issue: planRef(7, "Test that revenue is never negative", { state: "closed", close_reason: "completed" }) }]);
    });
    const link = await screen.findByRole("link", { name: /EG-7 Test that revenue is never negative/ }, LONG);
    expect(link).toHaveAttribute("href", "/pipelines/acme/issues/EG-7");
    expect(await screen.findByText("These issues were closed by this pull request.", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("Successfully merging this pull request may close these issues.")).toBeNull();
  });

  it("a merged pull request with still open issues says so, not that they were closed", async () => {
    setup("changes/p1/10", ALL_PLAN, (s) => {
      s.addPlanIssue(9, "Change fct_revenue");
      s.seedPlanLinks(10, [{ issue: planRef(9, "Change fct_revenue") }]);
    });
    expect(await screen.findByText("These issues were not closed by this pull request.", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("These issues were closed by this pull request.")).toBeNull();
    expect(screen.queryByText("Successfully merging this pull request may close these issues.")).toBeNull();
    expect(screen.getAllByText("Open").length).toBeGreaterThan(0);
  });

  it("a merged pull request with no linked issues has no closing sentence", async () => {
    setup("changes/p1/10", ALL_PLAN, (s) => {
      s.planLinks.delete(10);
    });
    expect(await screen.findByText("No linked issues.", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("These issues were closed by this pull request.")).toBeNull();
    expect(screen.queryByText("Successfully merging this pull request may close these issues.")).toBeNull();
  });

  it("the mock leaves issue_linked/unlinked out without dbt:plan:read and issue refs carry only five fields", () => {
    const hidden = new FakeDbtServer({ permissions: ["dbt:read", "dbt:cr:read"] });
    hidden.seedChangeRequests();
    hidden.crEvents.get(12)!.push(
      { id: "e6", kind: "issue_linked", at: "2026-12-08T07:41:00Z", data: { issue: planRef(9, "Change fct_revenue") } },
      { id: "e7", kind: "issue_unlinked", at: "2026-12-08T07:42:00Z", data: { issue: planRef(8, "Agree on the rule with Finance") } },
    );
    const hiddenReply = hidden.handle("GET", `/api/ws/${WS}/dbt/projects/p1/change-requests/12`);
    const hiddenKinds = ((hiddenReply.body as { timeline?: { items?: { kind: string }[] } }).timeline?.items ?? []).map((e) => e.kind);
    expect(hiddenKinds).not.toContain("issue_linked");
    expect(hiddenKinds).not.toContain("issue_unlinked");

    const all = new FakeDbtServer({ permissions: ["dbt:read", "dbt:cr:read", "dbt:plan:read", "dbt:plan:write"] });
    all.seedChangeRequests();
    all.addPlanIssue(9, "Change fct_revenue");
    all.seedPlanLinks(12, [{ issue: { number: 9, title: "Change fct_revenue" } }]);
    all.crEvents.get(12)!.push({ id: "e6", kind: "issue_linked", at: "2026-12-08T07:41:00Z", data: { issue: planRef(9, "Change fct_revenue") } });
    const allReply = all.handle("GET", `/api/ws/${WS}/dbt/projects/p1/change-requests/12`);
    const event = (allReply.body as { timeline: { items: { kind: string; data: { issue: Record<string, unknown> } }[] } }).timeline.items.find((e) => e.kind === "issue_linked")!;
    expect(Object.keys(event.data.issue).sort()).toEqual(["close_reason", "key", "number", "state", "title"]);
    const linksReply = all.handle("GET", `/api/ws/${WS}/dbt/projects/p1/change-requests/12/issues`);
    const link = (linksReply.body as { items: { issue: Record<string, unknown> }[] }).items[0]!;
    expect(Object.keys(link.issue).sort()).toEqual(["close_reason", "key", "number", "state", "title"]);
  });

  it("a refused search filter shows the server's sentence", async () => {
    setup("changes/p1/12", ALL_PLAN, (s) => {
      s.addPlanIssue(9, "Change fct_revenue");
      s.seedPlanLinks(12, [{ issue: planRef(9, "Change fct_revenue") }]);
      s.failAlways.set("GET /api/ws/acme/dbt/plan/issues", {
        status: 400,
        body: { error: "Unknown search term: bogus", code: "plan_search_invalid", details: { term: "bogus" } },
      });
    });
    await screen.findByText("Development", undefined, LONG);
    await userEvent.click(await screen.findByRole("button", { name: "Link an issue" }, LONG));
    await userEvent.type(await screen.findByLabelText("Search issues"), "bogus");
    expect(await screen.findByText("Unknown search term: bogus", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("No issues to link")).toBeNull();
  });

  it("links an issue from the menu and unlinks it", async () => {
    setup("changes/p1/12", ALL_PLAN, (s) => {
      s.addPlanIssue(3, "Book refunds on the day of the order");
    });
    await screen.findByText("Development", undefined, LONG);
    await userEvent.click(await screen.findByRole("button", { name: "Link an issue" }, LONG));
    await userEvent.type(await screen.findByLabelText("Search issues"), "refund");
    await userEvent.click(await screen.findByRole("button", { name: /EG-3 Book refunds/ }));
    await waitFor(() =>
      expect(server.calls.some((c) => c.method === "PUT" && c.path === "/api/ws/acme/dbt/plan/issues/3/pull-requests/p1/12")).toBe(true),
    );
    await screen.findByRole("link", { name: /EG-3 Book refunds/ });
    await userEvent.click(screen.getByRole("button", { name: "Unlink EG-3" }));
    await waitFor(() =>
      expect(server.calls.some((c) => c.method === "DELETE" && c.path === "/api/ws/acme/dbt/plan/issues/3/pull-requests/p1/12")).toBe(true),
    );
    await waitFor(() => expect(screen.queryByRole("link", { name: /EG-3 Book refunds/ })).toBeNull());
  });

  it("a link from the description cannot be removed here and says why", async () => {
    setup("changes/p1/12", ALL_PLAN, (s) => {
      s.addPlanIssue(9, "Change fct_revenue");
      s.seedPlanLinks(12, [{ issue: planRef(9, "Change fct_revenue"), from_description: true }]);
    });
    await screen.findByRole("link", { name: /EG-9 Change fct_revenue/ }, LONG);
    expect(screen.queryByRole("button", { name: "Unlink EG-9" })).toBeNull();
    expect(screen.getByText("Linked by the description. Edit it to remove the link.")).toBeTruthy();
  });

  it("without dbt:plan:read there is no block and no timeline event", async () => {
    setup("changes/p1/12", ALL, (s) => {
      s.addPlanIssue(9, "Change fct_revenue");
      s.seedPlanLinks(12, [{ issue: planRef(9, "Change fct_revenue") }]);
      s.crEvents.get(12)!.push({
        id: "e6",
        kind: "issue_linked",
        at: "2026-12-08T07:41:00Z",
        data: { issue: planRef(9, "Change fct_revenue") },
        actor: { id: "u2", display_name: "Minh Pham" },
      });
    });
    await screen.findByRole("heading", { level: 1, name: "Add orders_daily model #12" }, undefined, LONG);
    expect(screen.queryByText("Development")).toBeNull();
    expect(screen.queryByText(/linked an issue/i)).toBeNull();
    expect(server.calls.some((c) => c.path.endsWith("/change-requests/12/issues"))).toBe(false);
  });

  it("shows issue_linked and issue_unlinked events with the issue's title and state", async () => {
    setup("changes/p1/12", ALL_PLAN, (s) => {
      s.addPlanIssue(9, "Change fct_revenue");
      s.addPlanIssue(8, "Agree on the rule with Finance");
      s.crEvents.get(12)!.push(
        { id: "e6", kind: "issue_linked", at: "2026-12-08T07:41:00Z", data: { issue: planRef(9, "Change fct_revenue") }, actor: { id: "u2", display_name: "Minh Pham" } },
        { id: "e7", kind: "issue_unlinked", at: "2026-12-08T07:42:00Z", data: { issue: planRef(8, "Agree on the rule with Finance", { state: "closed", close_reason: "completed", status: "done" }) }, actor: { id: "u2", display_name: "Minh Pham" } },
      );
    });
    const timeline = await screen.findByTestId("cr-timeline", undefined, LONG);
    expect(within(timeline).getByText(/^linked an issue that may be closed by this pull request/i)).toBeTruthy();
    expect(within(timeline).getByRole("link", { name: /EG-9 Change fct_revenue/ })).toHaveAttribute("href", "/pipelines/acme/issues/EG-9");
    expect(within(timeline).getByText(/^unlinked an issue that may be closed by this pull request/i)).toBeTruthy();
    expect(within(timeline).getByRole("link", { name: /EG-8 Agree on the rule with Finance/ })).toBeTruthy();
  });

  it("the design card stays beside the new block", async () => {
    setup("changes/p1/12", [...ALL_PLAN, "dbt:design:read"], (s) => {
      s.changeRequests[0].design = { project_id: "p1", name: "orders-daily", title: "Orders daily", state: "approved", approved_revision: 1, approved_by: null };
    });
    expect(await screen.findByRole("link", { name: "Orders daily" }, LONG)).toBeTruthy();
    expect(screen.getByTestId("cr-design-card")).toBeTruthy();
    expect(screen.getByText("Development")).toBeTruthy();
  });
});

describe("Data diff on the Checks tab", () => {
  const checks = (path = "changes/p1/12?tab=checks") => path;

  it("offers one hint to turn it on when data diff is off, and nothing else", async () => {
    setup(checks(), ALL, (s) => s.seedDataDiff("off"));
    const hint = await screen.findByTestId("data-diff-off", undefined, LONG);
    expect(hint.textContent).toContain("checks.data_diff.enabled: true");
    expect(hint.textContent).toContain("By default it does not block a merge, unless an admin lists data-diff in required_checks");
    expect(screen.queryByTestId("data-diff-summary")).toBeNull();
  });

  it("shows the same hint when the run has no data diff check at all", async () => {
    setup(checks());
    expect(await screen.findByTestId("data-diff-off", undefined, LONG)).toBeTruthy();
  });

  it("shows rows added or removed, key counts, and 'masked' instead of a masked column", async () => {
    setup(checks(), ALL, (s) => s.seedDataDiff("ok"));
    const m = await screen.findByTestId("data-diff-model-orders_daily", undefined, LONG);
    expect(screen.getByTestId("data-diff-summary").textContent).toContain("3 compared, 2 changed, 1 skipped against r1");
    expect(within(m).getByTestId("data-diff-rows").textContent).toContain("1,000 → 1,042 rows (+42 rows)");
    expect(within(m).getByTestId("data-diff-keys").textContent).toContain("45 added, 3 removed, 12 changed, 940 unchanged");
    const cols = within(within(m).getByRole("table", { name: "orders_daily columns" }));
    expect(cols.getByText("revenue")).toBeTruthy();
    expect(cols.getByText("1.2%")).toBeTruthy();
    const email = cols.getByText("email").closest("tr")!;
    expect(within(email).getByText("masked")).toBeTruthy();
    expect(email.textContent).not.toMatch(/\d/);
  });

  it("says a model whose values are all masked cannot be compared", async () => {
    setup(checks(), ALL, (s) => s.seedDataDiff("masked"));
    const m = await screen.findByTestId("data-diff-model-customers_pii", undefined, LONG);
    expect(m.textContent).toContain("Values are masked for you, so they can't be compared.");
    expect(m.textContent).not.toMatch(/^.*\bSkipped\.$/);
  });

  it("shows only row counts, with the reason, for a model with a row filter", async () => {
    setup(checks(), ALL, (s) => s.seedDataDiff("ok"));
    const m = await screen.findByTestId("data-diff-model-customers", undefined, LONG);
    expect(within(m).getByTestId("data-diff-rows").textContent).toContain("500 → 520 rows (+20 rows)");
    expect(within(m).getByTestId("data-diff-row-filter").textContent).toContain("row filter applies");
    expect(within(m).queryByTestId("data-diff-keys")).toBeNull();
    expect(within(m).queryByRole("table")).toBeNull();
  });

  it("says why a model was skipped, and why a run that could not diff has no counts", async () => {
    setup(checks(), ALL, (s) => s.seedDataDiff("ok"));
    const m = await screen.findByTestId("data-diff-model-stg_orders", undefined, LONG);
    expect(within(m).getByText(/This model is a view/)).toBeTruthy();
    cleanup();
    setup(checks(), ALL, (s) => s.seedDataDiff("errored"));
    expect((await screen.findByTestId("data-diff-empty", undefined, LONG)).textContent).toContain("the engine cannot be read from CI");
  });
});

describe("Git connection tab", () => {
  it("is not offered without dbt:manage", async () => {
    setup("p1", ["dbt:read", "dbt:cr:read"]);
    await screen.findByText("Repository", undefined, LONG);
    expect(screen.queryByRole("tab", { name: "Git connection" })).toBeNull();
  });

  it("shows status and the last webhook, but never a secret", async () => {
    setup("p1?tab=git");
    expect(await screen.findByTestId("git-connection", undefined, LONG)).toBeTruthy();
    expect(await screen.findByText("Works")).toBeTruthy();
    expect(screen.getByTestId("git-last-delivery").textContent).toContain("200 pull_request.synchronize");
    expect(screen.getByTestId("git-webhook-url").textContent).toContain("/git-host/webhook");
    expect(screen.queryByTestId("git-webhook-secret")).toBeNull();
  });

  it("says why Save is off while the secret in use is selected (guard: helper text)", async () => {
    setup("p1?tab=git");
    await screen.findByTestId("git-connection", undefined, LONG);
    expect(await screen.findByText("This is the secret in use. Pick another one to change the token.")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("shows the webhook secret once: after Rotate it is there, after dismissing it is gone for good (guard: one-time)", async () => {
    setup("p1?tab=git");
    await userEvent.click(await screen.findByRole("button", { name: "Rotate webhook secret" }, LONG));
    const secret = await screen.findByTestId("git-webhook-secret");
    expect(secret.textContent).toBe(server.lastWebhookSecret);
    expect(screen.getByText(/shown only once/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "I have copied it" }));
    expect(screen.queryByTestId("git-webhook-secret")).toBeNull();
    cleanup();
    setup("p1?tab=git");
    await screen.findByTestId("git-webhook-url", undefined, LONG);
    expect(screen.queryByTestId("git-webhook-secret")).toBeNull();
    expect(document.body.textContent).not.toContain("whsec_");
  });

  it("connects a project with the chosen secret", async () => {
    setup("p1?tab=git", ALL, (s) => {
      s.gitHost = null;
    });
    expect(await screen.findByTestId("git-not-connected", undefined, LONG)).toBeTruthy();
    await userEvent.click(screen.getByRole("combobox", { name: "Secret that holds the token" }));
    await userEvent.click(await screen.findByRole("option", { name: "github-pat" }));
    await userEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(server.gitHost?.token_secret_id).toBe("sec1"));
  });
});

describe("Open a pull request dialog", () => {
  function renderDialog(canPush: boolean) {
    server = new FakeDbtServer({ permissions: ALL });
    server.seedChangeRequests();
    server.installFetch((name, value) => vi.stubGlobal(name, value));
    const onCreated = vi.fn();
    const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
    render(
      <QueryClientProvider client={client}>
        <CreateChangeRequestDialog ws={WS} projectId={PROJECT} branch="feature/new-thing" defaultBase="main" open onOpenChange={() => {}} onCreated={onCreated} canPush={canPush} />
      </QueryClientProvider>,
    );
    return onCreated;
  }

  it("offers Push when the branch is not on the remote, then creates (guard: branch_not_on_remote)", async () => {
    const onCreated = renderDialog(true);
    (server as unknown as { branch: string }).branch = "feature/new-thing";
    await userEvent.type(screen.getByLabelText("Title"), "New thing");
    await userEvent.click(screen.getByRole("button", { name: "Create pull request" }));
    expect(await screen.findByText(/not on the remote repository yet/, undefined, LONG)).toBeTruthy();
    const push = await screen.findByRole("button", { name: "Push branch and create" });
    // One primary action at a time: the plain Create button is gone while Push is offered.
    expect(screen.queryByRole("button", { name: "Create pull request" })).toBeNull();
    await userEvent.click(push);
    await waitFor(() => expect(onCreated).toHaveBeenCalled());
    expect(server.calls.some((c) => c.path.endsWith("/session/git/push"))).toBe(true);
  });

  it("without a Studio session it points at the Git panel instead of a Push button", async () => {
    renderDialog(false);
    await userEvent.type(screen.getByLabelText("Title"), "New thing");
    await userEvent.click(screen.getByRole("button", { name: "Create pull request" }));
    expect(await screen.findByText(/Push it from the Studio's Git panel/, undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Push branch and create" })).toBeNull();
  });

  it("says a branch can only have one open request, in words", async () => {
    renderDialog(true);
    server.remoteBranches.add("feature/new-thing");
    server.changeRequests[0].head_branch = "feature/new-thing";
    await userEvent.type(screen.getByLabelText("Title"), "New thing");
    await userEvent.click(screen.getByRole("button", { name: "Create pull request" }));
    const alert = await screen.findByRole("alert", undefined, LONG);
    expect(alert.textContent).not.toContain("change_request_exists");
    expect(alert.textContent?.length).toBeGreaterThan(20);
  });
});

describe("Home inbox", () => {
  it("shows a red-CI request and one merged by someone else as phrases", async () => {
    server = new FakeDbtServer({ permissions: ALL });
    server.seedChangeRequests();
    server.installFetch((name, value) => vi.stubGlobal(name, value));
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/home`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/home" element={<DbtHome />} />
          </Routes>
        </MemoryRouter>
      </QueryClientProvider>,
    );
    expect(await screen.findByText("#11 Rename customer_id to account_id", undefined, LONG)).toBeTruthy();
    expect(screen.getByText("CI failed")).toBeTruthy();
    expect(screen.getByText("Merged by someone else")).toBeTruthy();
    expect(screen.queryByText("ci_failed")).toBeNull();
    expect(screen.getByRole("link", { name: "#11 Rename customer_id to account_id" }).getAttribute("href")).toBe(`/explore/${WS}/dbt/changes/${PROJECT}/11`);
  });
});
