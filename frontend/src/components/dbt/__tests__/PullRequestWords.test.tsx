import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { toast } from "sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { StudioChangeRequest } from "@/components/dbt/changes/StudioChangeRequest";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { frontRollout } from "@/routes/dbt/deploy/rollout/__tests__/fakeRollout";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 30000 });

const ALL = [
  "dbt:read", "dbt:manage", "dbt:develop", "dbt:cr:read", "dbt:cr:create", "dbt:ci:run", "dbt:ci:preview",
  "dbt:review", "dbt:merge", "dbt:release:read", "dbt:deploy", "dbt:environment:read", "dbt:policy:manage",
  "dbt:job:read", "dbt:run:read",
];

let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  toast.dismiss();
  vi.unstubAllGlobals();
});

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function renderRoutes(path: string, permissions: string[] = ALL, tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.seedChangeRequests();
  tweak?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  frontRollout(server, (name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[`/pipelines/${WS}/${path}`]}>
          <Where />
          <Routes>
            <Route path="/pipelines/:workspace/*" element={<RequireFeature feature="dbt"><PipelinesRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

/** What a reader sees or hears: text, page titles, accessible names, tooltips, placeholders and toasts. */
function expectNoChangeRequest(where: string) {
  const seen: string[] = [document.title, `h1: ${Array.from(document.querySelectorAll("h1")).map((h) => h.textContent ?? "").join(" | ")}`];
  for (const el of Array.from(document.querySelectorAll("*"))) {
    for (const attr of ["aria-label", "title", "alt", "placeholder", "aria-description"]) {
      const v = el.getAttribute(attr);
      if (v) seen.push(`${attr}: ${v}`);
    }
    if (el instanceof HTMLInputElement && el.value) seen.push(`value: ${el.value}`);
  }
  seen.push(`text: ${document.body.textContent ?? ""}`);
  const offending = seen.filter((t) => /change\s+requests?/i.test(t));
  expect(offending, `${where} still says "change request"`).toEqual([]);
}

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
  release_id: null,
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 2, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
  ...over,
});

const release = (n: number, over: Record<string, unknown> = {}) => ({
  id: `rel${n}`,
  number: n,
  label: `r${n}`,
  sha: `${n}`.repeat(40).slice(0, 40),
  created_at: "2026-12-05T08:00:00Z",
  created_by: null,
  dbt_version: "1.9.4",
  change_requests: [],
  running_in: [],
  source: "ci",
  ...over,
});

const deployment = (id: string, over: Record<string, unknown> = {}) => ({
  id,
  environment_id: "env1",
  release_id: "rel2",
  from_release_id: "rel1",
  kind: "promote",
  status: "pending_approval",
  note: null,
  required_approvals: 2,
  updated_at: "2026-12-06T07:00:00Z",
  ...over,
});

describe("the word pull request", () => {
  it("no_change_request_on_screen", async () => {
    // The list: rows and page title.
    renderRoutes("changes");
    expect(await screen.findByRole("heading", { name: "Pull requests" }, LONG)).toBeInTheDocument();
    await screen.findByText("Add orders_daily model", undefined, LONG);
    expect(screen.getByRole("button", { name: "New pull request" })).toBeInTheDocument();
    expectNoChangeRequest("the list");

    // The list: an empty filter.
    const box = screen.getByRole("textbox", { name: "Search" });
    await userEvent.type(box, " head:no/such{Enter}");
    expect(await screen.findByText("No results")).toBeInTheDocument();
    expectNoChangeRequest("the list, empty");

    // The list: no open pull requests yet.
    cleanup();
    renderRoutes("changes", ALL, (s) => {
      s.changeRequests = [];
    });
    expect(await screen.findByText("No open pull requests", undefined, LONG)).toBeInTheDocument();
    expectNoChangeRequest("the list, empty");

    // The list: refused (no permission).
    cleanup();
    renderRoutes("changes", ["dbt:read"]);
    expect(await screen.findByText(/dbt:cr:read/, undefined, LONG)).toBeInTheDocument();
    expectNoChangeRequest("the list, refused");

    // The page and its tabs.
    cleanup();
    renderRoutes("changes/p1/12");
    expect(await screen.findByRole("heading", { level: 1, name: "Add orders_daily model #12" }, LONG)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Pull requests" }).getAttribute("href")).toBe(`/pipelines/${WS}/changes?project=${PROJECT}`);
    expectNoChangeRequest("the page");
    for (const tab of ["Commits", "Checks", "Files changed", "Impact", "Plan", "Conversation"]) {
      await userEvent.click(screen.getByRole("tab", { name: new RegExp(`^${tab}`) }));
      await waitFor(() => expect(screen.getByRole("tab", { name: new RegExp(`^${tab}`) })).toHaveAttribute("aria-selected", "true"));
      expectNoChangeRequest(`the page, ${tab} tab`);
    }
    // Files tab with no files yet.
    await userEvent.click(screen.getByRole("tab", { name: /^Files changed/ }));
    expect(await screen.findByTestId("files-empty")).toBeInTheDocument();
    expectNoChangeRequest("the page, empty files");

    // The page: checks that have not run yet.
    cleanup();
    renderRoutes("changes/p1/9?tab=checks");
    expect(await screen.findByText(/CI has not run on this pull request yet/, undefined, LONG)).toBeInTheDocument();
    expectNoChangeRequest("the page, checks not run");

    // The page: missing.
    cleanup();
    renderRoutes("changes/p1/99");
    expect(await screen.findByText("This pull request does not exist.", undefined, LONG)).toBeInTheDocument();
    expectNoChangeRequest("the page, missing");

    // The close dialog and its toast.
    cleanup();
    renderRoutes("changes/p1/12");
    await screen.findByRole("heading", { level: 1, name: "Add orders_daily model #12" }, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    const closeDialog = await screen.findByRole("alertdialog");
    expectNoChangeRequest("the close dialog");
    await userEvent.click(within(closeDialog).getByRole("button", { name: "Close pull request" }));
    await waitFor(() => expect(document.body.textContent).toContain("Pull request closed"));
    expectNoChangeRequest("the close toast");

    // Reopen and its toast.
    await userEvent.click(await screen.findByRole("button", { name: "Reopen" }));
    await waitFor(() => expect(document.body.textContent).toContain("Pull request reopened"));
    expectNoChangeRequest("the reopen toast");

    // The Studio chip: an existing pull request, and the create dialog with its toast.
    cleanup();
    server = new FakeDbtServer({ permissions: ALL });
    server.seedChangeRequests();
    server.installFetch((name, value) => vi.stubGlobal(name, value));
    frontRollout(server, (name, value) => vi.stubGlobal(name, value));
    {
      const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
      render(
        <QueryClientProvider client={client}>
          <TooltipProvider>
            <Toaster />
            <MemoryRouter initialEntries={[`/pipelines/${WS}/projects/${PROJECT}/studio`]}>
              <Routes>
                <Route path="/pipelines/:workspace/*" element={<StudioChangeRequest ws={WS} projectId={PROJECT} project={null} branch="feature/orders-daily" />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </QueryClientProvider>,
      );
    }
    expect(await screen.findByText("Pull request #12", undefined, LONG)).toBeInTheDocument();
    expectNoChangeRequest("the Studio chip");

    cleanup();
    server = new FakeDbtServer({ permissions: ALL });
    server.seedChangeRequests();
    server.remoteBranches.add("feature/new-thing");
    server.installFetch((name, value) => vi.stubGlobal(name, value));
    frontRollout(server, (name, value) => vi.stubGlobal(name, value));
    {
      const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
      render(
        <QueryClientProvider client={client}>
          <TooltipProvider>
            <Toaster />
            <MemoryRouter initialEntries={[`/pipelines/${WS}/projects/${PROJECT}/studio`]}>
              <Routes>
                <Route path="/pipelines/:workspace/*" element={<StudioChangeRequest ws={WS} projectId={PROJECT} project={null} branch="feature/new-thing" />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </QueryClientProvider>,
      );
    }
    await userEvent.click(await screen.findByRole("button", { name: "New pull request" }, LONG));
    const createDialog = await screen.findByRole("dialog");
    expectNoChangeRequest("the create dialog");
    await userEvent.type(within(createDialog).getByLabelText("Title"), "New thing");
    await userEvent.click(within(createDialog).getByRole("button", { name: "Create pull request" }));
    await waitFor(() => expect(document.body.textContent).toContain("Pull request #13 created"), LONG);
    expectNoChangeRequest("the create toast");

    // Home: the inbox kind and the empty state.
    cleanup();
    renderRoutes("home");
    expect((await screen.findAllByText("Pull request", undefined, LONG)).length).toBeGreaterThan(0);
    expectNoChangeRequest("Home");
    cleanup();
    renderRoutes("home", ALL, (s) => {
      s.inbox = [];
    });
    expect(await screen.findByText(/open pull requests show up here/, undefined, LONG)).toBeInTheDocument();
    expectNoChangeRequest("Home, empty");

    // Deployment: the deploy page and one deployment page.
    cleanup();
    renderRoutes("deploy", ALL, (s) => {
      s.environments.push(env());
      s.releases.push(release(2), release(1, { running_in: [{ environment_id: "env1", name: "prod" }] }));
      s.deployments.push(deployment("dep1"));
    });
    expect(await screen.findByRole("heading", { name: "Deploy" }, LONG)).toBeInTheDocument();
    expectNoChangeRequest("Deployment");

    cleanup();
    renderRoutes(`deploy/${PROJECT}/deployments/dep1`, ALL, (s) => {
      s.environments.push(env());
      s.releases.push(release(2), release(1, { running_in: [{ environment_id: "env1", name: "prod" }] }));
      s.deployments.push(deployment("dep1"));
    });
    expect(await screen.findByText(/Requested/, undefined, LONG)).toBeInTheDocument();
    expectNoChangeRequest("Deployment page");
  });

  it("every_old_url_still_opens", async () => {
    // /changes: the list.
    const list = renderRoutes("changes");
    expect(await screen.findByText("Add orders_daily model", undefined, LONG)).toBeInTheDocument();
    expect(screen.getByTestId("where").textContent).toBe(`/pipelines/${WS}/changes?q=is%3Aopen`);

    // /changes/:projectId/:n: the page.
    cleanup();
    renderRoutes(`changes/${PROJECT}/12`);
    expect(await screen.findByRole("heading", { level: 1, name: "Add orders_daily model #12" }, LONG)).toBeInTheDocument();
    expect(screen.getByTestId("where").textContent).toBe(`/pipelines/${WS}/changes/${PROJECT}/12`);

    // ?tab=reviews, from before the reviews moved, opens the conversation.
    cleanup();
    renderRoutes(`changes/${PROJECT}/12?tab=reviews`);
    // Its author has no review form; the merge box says why.
    expect(await screen.findByTestId("review-no-permission", undefined, LONG)).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Conversation" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByTestId("where").textContent).toBe(`/pipelines/${WS}/changes/${PROJECT}/12?tab=reviews`);
    void list;
  });
});
