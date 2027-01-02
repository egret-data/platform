import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";
import { ApiError } from "@/api/client";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { timelineSteps } from "@/routes/dbt/deploy/rollout/rolloutSteps";
import { freezeProblem } from "@/routes/dbt/deploy/PromotionPolicyDialog";
import { shaProblem } from "@/routes/dbt/deploy/CreateReleaseDialog";
import { DEPLOYMENT_STATUSES, DEPLOYMENT_STATUS_LABEL, commitUrl, personName, policyLines, statusLabel } from "@/routes/dbt/deploy/deployStatus";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { frontRollout } from "@/routes/dbt/deploy/rollout/__tests__/fakeRollout";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const READ = ["dbt:read", "dbt:environment:read", "dbt:release:read", "dbt:job:read", "dbt:run:read"];
const DEPLOYER = [...READ, "dbt:deploy"];

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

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

function open(path: string, permissions: string[], seed?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  seed?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  frontRollout(server, (name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[path.includes("/deployments/") ? `/pipelines/${WS}/${path}` : `/explore/${WS}/dbt/${path}`]}>
          <Routes>
            <Route
              path="/pipelines/:workspace/*"
              element={
                <RequireFeature feature="dbt">
                  <PipelinesRoutes />
                </RequireFeature>
              }
            />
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
}
const sent = (method: string, suffix: string) => server.calls.filter((c) => c.method === method && c.path.endsWith(suffix));

describe("dbt deploy error messages", () => {
  const api = (status: number, code: string) => new ApiError(status, "raw server text", code);

  it.each([
    ["freeze_window", 423, /freeze window/],
    ["self_approval", 403, /cannot approve/],
    ["policy_forbids", 403, /promotion policy/],
  ])("maps %s to a sentence that says what to do", (code, status, text) => {
    expect(dbtErrorKind(api(status, code))).toBe(code);
    const msg = dbtErrorMessage(api(status, code), "fallback");
    expect(msg).toMatch(text);
    expect(msg).not.toBe("raw server text");
  });

  it("shows the server's own sentence for deploy_in_progress, and a fixed one when it sent none", () => {
    const named = "prod already has r3 approved; it activates at 15:30 unless you cancel it";
    expect(dbtErrorMessage(new ApiError(409, named, "deploy_in_progress"), "fallback")).toBe(named);
    expect(dbtErrorMessage(new ApiError(409, "", "deploy_in_progress"), "fallback")).toMatch(/waiting for approval or running/);
  });

  it("explains a commit that is not on the default branch in words", () => {
    const e = new ApiError(422, "raw", "commit_not_on_default_branch");
    expect(dbtErrorKind(e)).toBe("commit_not_on_default_branch");
    expect(dbtErrorMessage(e, "fallback")).toMatch(/not on the project's default branch/);
    expect(dbtErrorKind(new ApiError(404, "gone", "commit_not_found"))).toBe("not_found");
  });

  it("turns a bare forbidden into a sentence, and keeps one the server wrote", () => {
    expect(dbtErrorMessage(new ApiError(403, "forbidden"), "fallback")).toMatch(/not allowed to do this/);
    expect(dbtErrorMessage(new ApiError(403, "Forbidden"), "fallback")).toMatch(/not allowed to do this/);
    expect(dbtErrorMessage(new ApiError(403, "you need dbt:deploy"), "fallback")).toBe("you need dbt:deploy");
  });

  it("passes the server's validation sentence on", () => {
    expect(dbtErrorMessage(new ApiError(400, "reason is required", "validation"), "fallback")).toBe("reason is required");
    expect(dbtErrorMessage(new ApiError(400, "", "validation"), "fallback")).toMatch(/not valid/);
  });

  it("keeps policy_forbids apart from a plain 403", () => {
    expect(dbtErrorKind(api(403, "policy_forbids"))).toBe("policy_forbids");
    expect(dbtErrorKind(new ApiError(403, "no"))).toBe("forbidden");
  });
});

describe("timeline and policy helpers", () => {
  it("orders requested, decisions, waiting and the outcome", () => {
    const steps = timelineSteps({
      ...deployment("d1", { status: "failed", note: "hotfix" }),
      timeline: {
        requested_at: "2026-12-06T07:00:00Z",
        requested_by: "aaaaaaaa-1",
        approvals: [{ user: "bbbbbbbb-2", decision: "approve", at: "2026-12-06T07:05:00Z" }],
        started_at: "2026-12-06T07:06:00Z",
        finished_at: "2026-12-06T07:09:00Z",
        error: "warehouse refused",
      },
    } as never);
    expect(steps.map((s) => s.title)).toEqual(["Requested by aaaaaaaa", "Approved by bbbbbbbb", "Deploy started", "Deploy failed"]);
    // The red banner already says "Failed: warehouse refused", so the step does not repeat it.
    expect(steps.at(-1)?.detail).toBeUndefined();
  });

  it("keeps a bare phase code on the step when the banner stays hidden", () => {
    const steps = timelineSteps({
      ...deployment("d1", { status: "failed" }),
      failed_phase: "auditing",
      timeline: { requested_at: "2026-12-06T07:00:00Z", approvals: [], finished_at: "2026-12-06T07:09:00Z", error: "audit_failed" },
    } as never);
    expect(steps.at(-1)?.detail).toBe("audit_failed");
  });

  it("says how many approvals are missing while it waits", () => {
    const steps = timelineSteps({ ...deployment("d1"), timeline: { requested_at: "2026-12-06T07:00:00Z", approvals: [] } } as never);
    expect(steps.at(-1)?.title).toBe("Waiting for 2 more approvals");
  });

  it("checks a freeze window before the server does", () => {
    expect(freezeProblem({ cron: "0 18 * * 5", duration: "60", tz: "UTC" })).toBeNull();
    expect(freezeProblem({ cron: "0 18", duration: "60", tz: "UTC" })).toMatch(/five cron fields/);
    expect(freezeProblem({ cron: "0 18 * * 5", duration: "0", tz: "UTC" })).toMatch(/Length/);
    expect(freezeProblem({ cron: "0 18 * * 5", duration: "60", tz: " " })).toMatch(/Time zone/);
  });
});

describe("My work", () => {
  it("lists what is waiting, with a link inside the app", async () => {
    open("home", READ, (s) => {
      s.inbox.push({ kind: "deployment_approval", title: "Deploy r2 to prod", status: "Waiting for approval", waiting_on: "you", updated_at: "2026-12-06T07:00:00Z", href: "/explore/acme/dbt/deploy/p1/deployments/d1" });
    });
    const link = await screen.findByRole("link", { name: "Deploy r2 to prod" }, LONG);
    expect(link.getAttribute("href")).toBe("/explore/acme/dbt/deploy/p1/deployments/d1");
    expect(screen.getByText("Waiting for approval")).toBeTruthy();
  });

  it("does not follow a link that leaves the app", async () => {
    open("home", READ, (s) => {
      s.inbox.push({ kind: "failed_run", title: "nightly failed", status: "Error", updated_at: "2026-12-06T07:00:00Z", href: "https://elsewhere.example/x" });
    });
    expect(await screen.findByText("nightly failed", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("link", { name: "nightly failed" })).toBeNull();
  });

  it("says when nothing waits", async () => {
    open("home", READ);
    expect(await screen.findByText("Nothing waiting for you", undefined, LONG)).toBeTruthy();
  });

  it("shows a refusal inside the shell", async () => {
    open("home", []);
    expect(await screen.findByText(/dbt:read/, undefined, LONG)).toBeTruthy();
  });
});

describe("Deploy page", () => {
  const seed = (s: FakeDbtServer) => {
    s.environments.push(env({ release_id: "rel1" }), env({ id: "env2", name: "staging", deployment_type: "staging" }));
    s.releases.push(release(2), release(1, { running_in: [{ environment_id: "env1", name: "prod" }] }));
    s.deployments.push(deployment("dep2", { environment_id: "env1" }));
  };

  it("shows the pinned release, a running-HEAD warning, the latest deployment and the policy", async () => {
    open("deploy", READ, seed);
    const prod = (await screen.findAllByText("prod", undefined, LONG))[0].closest("tr")!;
    expect(within(prod).getByText("r1")).toBeTruthy();
    expect(within(prod).getByText("Waiting for approval")).toBeTruthy();
    expect(within(prod).getByText("Manual, 2 approvals")).toBeTruthy();
    const staging = screen.getAllByText("staging")[0].closest("tr")!;
    expect(within(staging).getByText("Running HEAD")).toBeTruthy();
    expect(within(staging).getByText("None yet")).toBeTruthy();
  });

  it("hides Deploy and Roll back without dbt:deploy", async () => {
    open("deploy", READ, seed);
    await screen.findAllByText("prod", undefined, LONG);
    expect(screen.queryByRole("button", { name: /Deploy release/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /Roll back/ })).toBeNull();
  });

  it("explains an empty page: no releases yet", async () => {
    open("deploy", DEPLOYER, (s) => s.environments.push(env()));
    expect(await screen.findByText("No releases yet", undefined, LONG)).toBeTruthy();
    expect(screen.getByRole("button", { name: /Deploy release/ }).hasAttribute("disabled")).toBe(true);
  });

  it("deploys a release and opens the new deployment", async () => {
    open("deploy", DEPLOYER, seed);
    await userEvent.click(await screen.findByRole("button", { name: /Deploy release/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Environment" }));
    await userEvent.click(screen.getByRole("option", { name: "staging" }));
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Release" }));
    await userEvent.click(screen.getByRole("option", { name: /r2/ }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Deploy" }));
    await waitFor(() => expect(sent("POST", "/environments/env2/deployments")).toHaveLength(1), LONG);
    expect(sent("POST", "/environments/env2/deployments")[0].body).toMatchObject({ release_id: "rel2", kind: "promote" });
    const card = await screen.findByRole("region", { name: "staging" }, LONG);
    expect(await within(card).findByText("Timeline", undefined, LONG)).toBeTruthy();
  });

  it("shows the server's refusal in words and keeps the dialog open", async () => {
    open("deploy", DEPLOYER, seed);
    server.failNext.set("POST /environments/env2/deployments", { status: 409, body: { error: "staging already has a deployment; r3 is waiting for approval or running", code: "deploy_in_progress" } });
    await userEvent.click(await screen.findByRole("button", { name: /Deploy release/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Environment" }));
    await userEvent.click(screen.getByRole("option", { name: "staging" }));
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Release" }));
    await userEvent.click(screen.getByRole("option", { name: /r2/ }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Deploy" }));
    expect(await within(dialog).findByText(/waiting for approval or running/, undefined, LONG)).toBeTruthy();
  });

  it("rolls back to the release it replaced", async () => {
    open("deploy", DEPLOYER, (s) => {
      seed(s);
      s.deployments[0] = deployment("dep2", { status: "active", from_release_id: "rel0" });
      s.releases.push(release(0));
      s.environments[0] = env({ release_id: "rel2" });
    });
    await userEvent.click(await screen.findByRole("button", { name: "Roll back prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Roll back" }));
    await waitFor(() => expect(sent("POST", "/environments/env1/deployments")).toHaveLength(1), LONG);
    expect(sent("POST", "/environments/env1/deployments")[0].body).toMatchObject({ release_id: "rel0", kind: "rollback" });
  });

  it("names a deployment by its move, never by its id", async () => {
    open("deploy", READ, seed);
    const link = await screen.findByRole("link", { name: /prod: r1 → r2/ }, LONG);
    expect(link.getAttribute("href")).toContain("/deployments/dep2");
    expect(screen.queryByText("dep2")).toBeNull();
  });

  it("keeps the project and filters in the URL-driven controls", async () => {
    open("deploy?status=failed", READ, seed);
    await screen.findAllByText("prod", undefined, LONG);
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/deployments") && c.query.getAll("status").includes("failed"))).toBe(true), LONG);
    expect(await screen.findByText("No deployment matches these filters", undefined, LONG)).toBeTruthy();
  });
});

describe("Create release", () => {
  const SHA = "ab".repeat(20);
  const seed = (s: FakeDbtServer) => {
    s.environments.push(env());
    s.releases.push(release(1, { sha: "cd".repeat(20) }));
  };
  const CREATOR = [...DEPLOYER, "dbt:release:create"];

  it("is a secondary button, shown only with dbt:release:create", async () => {
    open("deploy", DEPLOYER, seed);
    await screen.findByText("r1", undefined, LONG);
    expect(screen.queryByRole("button", { name: "Create release" })).toBeNull();
    cleanup();
    open("deploy", CREATOR, seed);
    expect(await screen.findByRole("button", { name: "Create release" }, LONG)).toBeTruthy();
    expect(screen.getByRole("button", { name: /Deploy release/ })).toBeTruthy();
  });

  it("creates a release from a commit SHA", async () => {
    open("deploy", CREATOR, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Create release" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.type(within(dialog).getByLabelText("Commit SHA"), SHA.toUpperCase());
    await userEvent.click(within(dialog).getByRole("button", { name: "Create release" }));
    await waitFor(() => expect(sent("POST", "/releases")).toHaveLength(1), LONG);
    expect(sent("POST", "/releases")[0].body).toEqual({ sha: SHA });
    expect(await screen.findByText("r2", undefined, LONG)).toBeTruthy();
  });

  it("explains a commit that already has a release", async () => {
    open("deploy", CREATOR, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Create release" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.type(within(dialog).getByLabelText("Commit SHA"), "cd".repeat(20));
    await userEvent.click(within(dialog).getByRole("button", { name: "Create release" }));
    expect(await within(dialog).findByText("This commit already has a release. Open the existing release instead.", undefined, LONG)).toBeTruthy();
  });

  it("refuses a short SHA before sending", async () => {
    open("deploy", CREATOR, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Create release" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.type(within(dialog).getByLabelText("Commit SHA"), "abc123");
    await userEvent.click(within(dialog).getByRole("button", { name: "Create release" }));
    expect(await within(dialog).findByText(/40-character/)).toBeTruthy();
    expect(sent("POST", "/releases")).toHaveLength(0);
    expect(shaProblem("")).toMatch(/Enter/);
    expect(shaProblem(SHA)).toBeNull();
  });
});

describe("commit links and policy lines", () => {
  it("links a commit on known hosts only", () => {
    expect(commitUrl("https://git.example.com/acme/shop.git", "abc")).toBe("https://git.example.com/acme/shop/commit/abc");
    expect(commitUrl("git@github.com:acme/shop.git", "abc")).toBe("https://github.com/acme/shop/commit/abc");
    expect(commitUrl("https://bitbucket.org/acme/shop", "abc")).toBe("https://bitbucket.org/acme/shop/commits/abc");
    expect(commitUrl("https://user:secret@git.example.com/acme/shop", "abc")).toBe("https://git.example.com/acme/shop/commit/abc");
    expect(commitUrl("file:///srv/repo", "abc")).toBeNull();
    expect(commitUrl("", "abc")).toBeNull();
  });

  it("spells the policy out", () => {
    const lines = policyLines({ mode: "manual", source_env: null, required_approvals: 2, allow_self_approval: false, wait_minutes: 5, freeze_windows: [{ cron: "0 18 * * 5", duration_minutes: 60, tz: "UTC" }] }, []);
    expect(lines).toEqual(["Someone deploys a release by hand.", "Needs 2 approvals.", "Waits 5 min after approval.", "Frozen for 60 min from 0 18 * * 5 (UTC)."]);
  });
});

describe("Deployment page", () => {
  const seed = (s: FakeDbtServer) => {
    s.environments.push(env());
    s.releases.push(release(2), release(1));
    s.deployments.push(deployment("dep1"));
  };
  const at = `deploy/${PROJECT}/deployments/dep1`;

  it("offers Approve, Reject and Cancel to a deployer while it waits", async () => {
    open(at, DEPLOYER, seed);
    expect(await screen.findByRole("button", { name: "Approve" }, LONG)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Reject" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Cancel deployment" })).toBeTruthy();
    expect(screen.getByText("r1 → r2")).toBeTruthy();
    expect(screen.getByText("Waiting for 2 more approvals")).toBeTruthy();
  });

  it("shows no action to a reader", async () => {
    open(at, READ, seed);
    await screen.findByText("Timeline", undefined, LONG);
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Reject" })).toBeNull();
  });

  it("offers nothing once it is done", async () => {
    open(at, DEPLOYER, (s) => {
      seed(s);
      s.deployments[0].status = "active";
    });
    await screen.findByText("Timeline", undefined, LONG);
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Cancel deployment" })).toBeNull();
  });

  it("approves", async () => {
    open(at, DEPLOYER, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Approve" }, LONG));
    await waitFor(() => expect(sent("POST", "/deployments/dep1/approve")).toHaveLength(1), LONG);
  });

  it("explains a refused self-approval", async () => {
    open(at, DEPLOYER, seed);
    server.failNext.set("POST /deployments/dep1/approve", { status: 403, body: { error: "no", code: "self_approval" } });
    await userEvent.click(await screen.findByRole("button", { name: "Approve" }, LONG));
    expect(await screen.findByText(/cannot approve/, undefined, LONG)).toBeTruthy();
  });

  it("rejects only with a reason", async () => {
    open(at, DEPLOYER, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Reject" }, LONG));
    const dialog = await screen.findByRole("dialog");
    const submit = within(dialog).getByRole("button", { name: "Reject" });
    expect(submit.hasAttribute("disabled")).toBe(true);
    await userEvent.type(within(dialog).getByLabelText("Reason"), "Not before the freeze ends");
    await userEvent.click(submit);
    await waitFor(() => expect(sent("POST", "/deployments/dep1/reject")).toHaveLength(1), LONG);
    expect(sent("POST", "/deployments/dep1/reject")[0].body).toEqual({ reason: "Not before the freeze ends" });
  });

  it("cancels after a confirmation", async () => {
    open(at, DEPLOYER, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Cancel deployment" }, LONG));
    const confirm = await screen.findByRole("alertdialog");
    await userEvent.click(within(confirm).getByRole("button", { name: "Cancel deployment" }));
    await waitFor(() => expect(sent("POST", "/deployments/dep1/cancel")).toHaveLength(1), LONG);
  });

  it("shows where the release comes from, the approvals and the policy", async () => {
    open(at, READ, (s) => {
      seed(s);
      s.deployments[0].timeline = {
        requested_at: "2026-12-06T07:00:00Z",
        requested_by: "aaaaaaaa-1",
        approvals: [{ user: "bbbbbbbb-2", decision: "approve", reason: "Looks right", at: "2026-12-06T07:05:00Z" }],
      };
    });
    expect(await screen.findByText("Approvals", undefined, LONG)).toBeTruthy();
    expect(screen.getByText("Needs 1 more approval (2 required)")).toBeTruthy();
    expect(screen.getAllByText("Looks right").length).toBeGreaterThan(0);
    expect(screen.getByText("Needs 2 approvals.")).toBeTruthy();
    const commit = screen.getByRole("link", { name: /^2222222/ });
    expect(commit.getAttribute("href")).toBe("https://git.example.com/acme/shop/commit/" + "2".repeat(40));
  });

  it("says a rollback needs no approval, not that the environment needs none", async () => {
    open(at, [...READ], (s) => {
      seed(s);
      Object.assign(s.deployments[0], { kind: "rollback", status: "active", required_approvals: 0 });
      s.deployments[0].timeline = { requested_at: "2026-12-06T07:00:00Z", requested_by: "aaaaaaaa-1", approvals: [] };
    });
    expect(await screen.findByText("A rollback needs no approval.", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("This environment needs no approval.")).toBeNull();
  });

  it("links the first run on the release once it is active", async () => {
    open(at, [...READ, "dbt:run:read"], (s) => {
      seed(s);
      s.deployments[0].status = "active";
      s.runs.push({ id: "run9aaaa-0000", job_id: "j", environment_id: "env1", status: "success", release_id: "rel2", git_sha: "2", triggered_by: { kind: "schedule", user: null }, queued_at: "2026-12-06T09:00:00Z", steps: [], artifacts: [] });
    });
    const link = await screen.findByRole("link", { name: "Run run9aaaa" }, LONG);
    expect(link.getAttribute("href")).toBe(`/pipelines/${WS}/runs/${PROJECT}/run9aaaa-0000`);
  });

  it("shows the reason a deployment was rejected", async () => {
    open(at, READ, (s) => {
      seed(s);
      s.deployments[0].status = "rejected";
      s.deployments[0].timeline = { requested_at: "2026-12-06T07:00:00Z", approvals: [{ user: "cccccccc-3", decision: "reject", reason: "Wait for the audit", at: "2026-12-06T07:10:00Z" }] };
    });
    expect(await screen.findByText("Rejected by cccccccc: Wait for the audit", undefined, LONG)).toBeTruthy();
  });

  it("explains a refused reject and a refused cancel in words", async () => {
    open(at, DEPLOYER, seed);
    server.failNext.set("POST /deployments/dep1/reject", { status: 403, body: { error: "no", code: "self_approval" } });
    await userEvent.click(await screen.findByRole("button", { name: "Reject" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.type(within(dialog).getByLabelText("Reason"), "No");
    await userEvent.click(within(dialog).getByRole("button", { name: "Reject" }));
    expect(await within(dialog).findByText(/cannot approve or reject it/, undefined, LONG)).toBeTruthy();
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    server.failNext.set("POST /deployments/dep1/cancel", { status: 403, body: { error: "no", code: "policy_forbids" } });
    await userEvent.click(screen.getByRole("button", { name: "Cancel deployment" }));
    const confirm = await screen.findByRole("alertdialog");
    await userEvent.click(within(confirm).getByRole("button", { name: "Cancel deployment" }));
    expect(await screen.findByText(/promotion policy/, undefined, LONG)).toBeTruthy();
  });

  it("says when the deployment does not exist", async () => {
    open(`deploy/${PROJECT}/deployments/nope`, DEPLOYER, seed);
    expect(await screen.findByText("This deployment does not exist.", undefined, LONG)).toBeTruthy();
  });
});

describe("Promotion policy form", () => {
  const seed = (s: FakeDbtServer) => s.environments.push(env());
  const MANAGER = [...READ, "dbt:environment:manage", "dbt:policy:manage"];

  it("is offered only with dbt:policy:manage", async () => {
    open(`${PROJECT}?tab=environments`, [...READ, "dbt:environment:manage"], seed);
    await screen.findByText("prod", undefined, LONG);
    expect(screen.queryByRole("button", { name: /promotion policy/ })).toBeNull();
  });

  it("saves the policy with self-approval off", async () => {
    open(`${PROJECT}?tab=environments`, MANAGER, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Edit promotion policy of prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    const approvals = within(dialog).getByLabelText("Required approvals");
    await userEvent.clear(approvals);
    await userEvent.type(approvals, "3");
    expect(within(dialog).getByText(/cannot approve your own/)).toBeTruthy();
    await userEvent.click(within(dialog).getByRole("button", { name: "Save policy" }));
    await waitFor(() => expect(sent("PATCH", "/environments/env1/promotion-policy")).toHaveLength(1), LONG);
    expect(sent("PATCH", "/environments/env1/promotion-policy")[0].body).toMatchObject({ mode: "manual", required_approvals: 3, allow_self_approval: false, freeze_windows: [] });
  });

  it("shows the workspace floor refusal beside the form", async () => {
    open(`${PROJECT}?tab=environments`, MANAGER, seed);
    server.failNext.set("PATCH /environments/env1/promotion-policy", { status: 403, body: { error: "Workspace requires at least 1 approval for prod", code: "policy_forbids" } });
    await userEvent.click(await screen.findByRole("button", { name: "Edit promotion policy of prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Save policy" }));
    expect(await within(dialog).findByText(/workspace minimum/, undefined, LONG)).toBeTruthy();
    expect(within(dialog).getByLabelText("Required approvals")).toBeTruthy();
  });

  it("picks the time zone from a list and shows the next freeze", async () => {
    open(`${PROJECT}?tab=environments`, MANAGER, (s) =>
      s.environments.push(env({ promotion_policy: { mode: "manual", source_env: null, required_approvals: 1, allow_self_approval: false, wait_minutes: 0, freeze_windows: [{ cron: "0 18 * * 5", duration_minutes: 60, tz: "UTC" }] } })),
    );
    await userEvent.click(await screen.findByRole("button", { name: "Edit promotion policy of prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByRole("combobox", { name: "Time zone" })).toBeTruthy();
    expect(within(dialog).queryByRole("textbox", { name: "Time zone" })).toBeNull();
    expect(await within(dialog).findByText(/^Next freeze: .*2026/, undefined, LONG)).toBeTruthy();
  });

  it("lets an automatic policy follow another environment", async () => {
    open(`${PROJECT}?tab=environments`, MANAGER, (s) => s.environments.push(env(), env({ id: "env2", name: "staging", deployment_type: "staging" })));
    await userEvent.click(await screen.findByRole("button", { name: "Edit promotion policy of prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Promotion" }));
    await userEvent.click(screen.getByRole("option", { name: /Automatic/ }));
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Follow" }));
    await userEvent.click(screen.getByRole("option", { name: "staging" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Save policy" }));
    await waitFor(() => expect(sent("PATCH", "/environments/env1/promotion-policy")).toHaveLength(1), LONG);
    expect(sent("PATCH", "/environments/env1/promotion-policy")[0].body).toMatchObject({ mode: "auto", source_env: "env2" });
  });

  it("refuses a bad freeze window before sending", async () => {
    open(`${PROJECT}?tab=environments`, MANAGER, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Edit promotion policy of prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Freeze window" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Save policy" }));
    expect(await within(dialog).findByText(/five cron fields/)).toBeTruthy();
    expect(sent("PATCH", "/promotion-policy")).toHaveLength(0);
  });
});

describe("Environments tab and runs show the release", () => {
  it("warns on an environment with no pinned release", async () => {
    open(`${PROJECT}?tab=environments`, READ, (s) => s.environments.push(env()));
    expect(await screen.findByText("Running HEAD", undefined, LONG)).toBeTruthy();
  });

  it("labels a run with its release, or warns that it ran HEAD", async () => {
    open(`${PROJECT}?tab=runs`, READ, (s) => {
      s.environments.push(env());
      s.releases.push(release(2));
      const base = { job_id: "j", environment_id: "env1", status: "success", git_sha: "abcdef0123456789", triggered_by: { kind: "schedule", user: null }, queued_at: "2026-12-06T07:00:00Z", started_at: null, finished_at: null, error: null, overlap_skipped: false, steps: [], artifacts: [] };
      s.runs.push({ ...base, id: "run1aaaa-0000", release_id: "rel2" }, { ...base, id: "run2bbbb-0000", release_id: null });
    });
    expect(await screen.findByText(/r2 abcdef0/, undefined, LONG)).toBeTruthy();
    expect(screen.getByText("Running HEAD")).toBeTruthy();
  });
});

// ---- QA fixes on the real backend (#1048 contract) ----

const soon = (minutes: number) => new Date(Date.now() + minutes * 60_000 + 20_000).toISOString();
const ADA = { id: "aaaaaaaa-1111", display_name: "Ada Lovelace" };
const GRACE = { id: "bbbbbbbb-2222", display_name: "Grace Hopper" };
const none = { approve: false, reject: false, cancel: false };

describe("buttons follow viewer_can", () => {
  const at = `deploy/${PROJECT}/deployments/dep1`;
  const seed = (viewer: Record<string, boolean>, status = "pending_approval") => (s: FakeDbtServer) => {
    s.environments.push(env());
    s.releases.push(release(2), release(1));
    s.deployments.push(deployment("dep1", { status, viewer_can: viewer }));
  };

  it("shows only what the server allows, even to someone with dbt:deploy", async () => {
    open(at, DEPLOYER, seed({ approve: false, reject: true, cancel: true }));
    await screen.findByRole("button", { name: "Reject" }, LONG);
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    expect(screen.getByRole("button", { name: "Cancel deployment" })).toBeTruthy();
  });

  it("offers Approve alone when that is all it allows", async () => {
    open(at, DEPLOYER, seed({ approve: true, reject: false, cancel: false }));
    await screen.findByRole("button", { name: "Approve" }, LONG);
    expect(screen.queryByRole("button", { name: "Reject" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Cancel deployment" })).toBeNull();
  });

  it("explains why there is nothing to press while it waits", async () => {
    open(at, DEPLOYER, seed(none));
    expect(await screen.findByText(/You cannot approve or reject this deployment/, undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
  });

  it("does not infer rights from dbt:deploy when the reader may not act", async () => {
    open(at, READ, seed({ approve: true, reject: true, cancel: true }));
    expect(await screen.findByRole("button", { name: "Approve" }, LONG)).toBeTruthy();
  });

  it("says a bare 403 in words", async () => {
    open(at, DEPLOYER, seed({ approve: true, reject: true, cancel: true }));
    server.failNext.set("POST /deployments/dep1/approve", { status: 403, body: { error: "forbidden" } });
    await userEvent.click(await screen.findByRole("button", { name: "Approve" }, LONG));
    expect(await screen.findByText(/not allowed to do this/, undefined, LONG)).toBeTruthy();
    expect(screen.queryByText(/^forbidden$/i)).toBeNull();
  });
});

describe("an approved deployment says when it goes live", () => {
  const seed = (s: FakeDbtServer) => {
    s.environments.push(env({ release_id: "rel1" }));
    s.releases.push(release(2), release(1));
    s.deployments.push(deployment("dep1", { status: "approved", activates_at: soon(23), required_approvals: 1, viewer_can: { approve: false, reject: false, cancel: true } }));
  };

  it("shows the local time and the wait on the detail page, and can cancel", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, DEPLOYER, seed);
    expect(await screen.findByText(/Activates at .* \(in 23 minutes\)\. Cancel the deployment to stop it/, undefined, LONG)).toBeTruthy();
    expect(screen.getByText(/^Goes live$/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Cancel deployment" })).toBeTruthy();
  });

  it("shows it in the Deployments list and beside the environment", async () => {
    open("deploy", DEPLOYER, seed);
    const rows = await screen.findAllByText(/Activates at .* \(in 23 minutes\)/, undefined, LONG);
    expect(rows.length).toBeGreaterThanOrEqual(2);
  });

  it("warns a rollback that waiting deployments are cancelled", async () => {
    open("deploy", DEPLOYER, seed);
    await userEvent.click(await screen.findByRole("button", { name: "Roll back prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/Rolling back prod: 1 waiting deployment will be cancelled and will not go\s+live \(r2, approved\)/)).toBeTruthy();
  });

  it("counts several waiting deployments in the plural", async () => {
    open("deploy", DEPLOYER, (s) => {
      seed(s);
      s.deployments.push(deployment("dep9", { status: "pending_approval", release_id: "rel1", viewer_can: none }));
    });
    await userEvent.click(await screen.findByRole("button", { name: "Roll back prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/2 waiting deployments will be cancelled and will not go\s+live/)).toBeTruthy();
    expect(within(dialog).queryByText(/1 waiting deployment /)).toBeNull();
  });

  it("does not warn when nothing waits", async () => {
    open("deploy", DEPLOYER, (s) => {
      seed(s);
      s.deployments[0].status = "active";
      s.deployments[0].activates_at = null;
    });
    await userEvent.click(await screen.findByRole("button", { name: "Roll back prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).queryByText(/cancels the/)).toBeNull();
  });
});

describe("My work uses readable statuses", () => {
  it("never shows a raw status code", async () => {
    open("home", READ, (s) => {
      s.inbox.push(
        { kind: "deployment_approval", title: "Deploy r2 to prod", status: "pending_approval", waiting_on: "you", updated_at: "2026-12-06T07:00:00Z", href: "/explore/acme/dbt/deploy/p1/deployments/d1" },
        { kind: "deployment_approval", title: "Deploy r3 to prod", status: "approved", updated_at: "2026-12-06T07:00:00Z", href: "/explore/acme/dbt/deploy/p1/deployments/d2" },
      );
    });
    expect(await screen.findByText("Waiting for approval", undefined, LONG)).toBeTruthy();
    expect(screen.getByText("Approved")).toBeTruthy();
    expect(screen.queryByText(/pending_approval/)).toBeNull();
  });

  it("uses one label function for every status, and humanizes one it does not know", () => {
    for (const k of DEPLOYMENT_STATUSES) expect(statusLabel(k)).toBe(DEPLOYMENT_STATUS_LABEL[k]);
    expect(statusLabel("needs_review")).toBe("Needs review");
  });
});

describe("people are named, not shown as ids", () => {
  const seed = (s: FakeDbtServer) => {
    s.environments.push(env());
    s.releases.push(release(2), release(1));
    s.deployments.push(
      deployment("dep1", {
        requested_by: ADA,
        timeline: {
          requested_at: "2026-12-06T07:00:00Z",
          requested_by: ADA.id,
          approvals: [{ user: GRACE.id, display_name: GRACE.display_name, decision: "approve", at: "2026-12-06T07:05:00Z" }],
        },
      }),
    );
  };

  it("names the requester and the approver on the detail page", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, READ, seed);
    expect((await screen.findAllByText(/Requested by Ada Lovelace/, undefined, LONG)).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/Approved by Grace Hopper/).length).toBeGreaterThan(0);
    expect(screen.queryByText(/aaaaaaaa|bbbbbbbb/)).toBeNull();
  });

  it("adds a Requested by column to the Deployments list", async () => {
    open("deploy", READ, seed);
    expect(await screen.findByRole("columnheader", { name: "Requested by" }, LONG)).toBeTruthy();
    expect(screen.getByText("Ada Lovelace")).toBeTruthy();
  });

  it("falls back to a short id only when the server sent no name", () => {
    expect(personName(null, "cccccccc-3333")).toBe("cccccccc");
    expect(personName({ display_name: " " }, "cccccccc-3333")).toBe("cccccccc");
    expect(personName(ADA)).toBe("Ada Lovelace");
  });
});

describe("the timeline tells how it ended", () => {
  const base = (status: string, timeline: Record<string, unknown>) =>
    ({ ...deployment("d1", { status, requested_by: ADA }), timeline: { requested_at: "2026-12-06T07:00:00Z", approvals: [], ...timeline } }) as never;

  it("shows a cancellation with who and why", () => {
    const steps = timelineSteps(base("cancelled", { finished_at: "2026-12-06T07:30:00Z", cancelled: { actor: GRACE, reason: "Cancelled by rollback to r1", at: "2026-12-06T07:30:00Z" } }));
    expect(steps.map((s) => s.title)).toEqual(["Requested by Ada Lovelace", "Cancelled by Grace Hopper"]);
    expect(steps.at(-1)?.detail).toBe("Cancelled by rollback to r1");
  });

  it("shows a cancellation by the system without an actor", () => {
    const steps = timelineSteps(base("cancelled", { cancelled: { actor: null, reason: "Cancelled by rollback to r1", at: "2026-12-06T07:30:00Z" } }));
    expect(steps.at(-1)).toMatchObject({ title: "Cancelled", detail: "Cancelled by rollback to r1" });
  });

  it("shows a rejection once, with actor and reason", () => {
    const steps = timelineSteps(
      base("rejected", {
        approvals: [{ user: GRACE.id, display_name: GRACE.display_name, decision: "reject", reason: "Wait for the audit", at: "2026-12-06T07:10:00Z" }],
        rejected: { actor: GRACE, reason: "Wait for the audit", at: "2026-12-06T07:10:00Z" },
      }),
    );
    expect(steps.map((s) => s.title)).toEqual(["Requested by Ada Lovelace", "Rejected by Grace Hopper"]);
    expect(steps.at(-1)?.detail).toBe("Wait for the audit");
  });

  it("shows when a newer deployment took over", () => {
    const steps = timelineSteps(base("superseded", { superseded_at: "2026-12-06T08:00:00Z", finished_at: "2026-12-06T08:00:00Z" }));
    expect(steps.at(-1)).toMatchObject({ title: "Superseded by a newer deployment" });
    expect(steps.filter((s) => /Finished|Superseded$/.test(s.title))).toHaveLength(0);
  });

  it("renders the cancelled event on the page", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, READ, (s) => {
      s.environments.push(env());
      s.releases.push(release(2), release(1));
      s.deployments.push(deployment("dep1", { status: "cancelled", viewer_can: none, timeline: { requested_at: "2026-12-06T07:00:00Z", approvals: [], cancelled: { actor: GRACE, reason: "Cancelled by rollback to r1", at: "2026-12-06T07:30:00Z" } } }));
    });
    expect((await screen.findAllByText(/Cancelled by Grace Hopper/, undefined, LONG)).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/Cancelled by rollback to r1/).length).toBeGreaterThan(0);
  });
});

describe("a reject needs its reason up front", () => {
  it("marks the reason required and sends nothing without it", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, DEPLOYER, (s) => {
      s.environments.push(env());
      s.releases.push(release(2), release(1));
      s.deployments.push(deployment("dep1"));
    });
    await userEvent.click(await screen.findByRole("button", { name: "Reject" }, LONG));
    const dialog = await screen.findByRole("dialog");
    expect((within(dialog).getByLabelText("Reason") as HTMLTextAreaElement).required).toBe(true);
    expect(within(dialog).getByText(/Required\./)).toBeTruthy();
    await userEvent.type(within(dialog).getByLabelText("Reason"), "   ");
    expect(within(dialog).getByRole("button", { name: "Reject" }).hasAttribute("disabled")).toBe(true);
    expect(sent("POST", "/deployments/dep1/reject")).toHaveLength(0);
  });

  it("shows a server validation refusal beside the form", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, DEPLOYER, (s) => {
      s.environments.push(env());
      s.releases.push(release(2), release(1));
      s.deployments.push(deployment("dep1"));
    });
    server.failNext.set("POST /deployments/dep1/reject", { status: 400, body: { error: "a reason is required to reject", code: "validation" } });
    await userEvent.click(await screen.findByRole("button", { name: "Reject" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.type(within(dialog).getByLabelText("Reason"), "No");
    await userEvent.click(within(dialog).getByRole("button", { name: "Reject" }));
    expect(await within(dialog).findByText("a reason is required to reject", undefined, LONG)).toBeTruthy();
  });
});

describe("an inbox link that matches no route", () => {
  it("shows Not found instead of a blank page", async () => {
    open("p1/deployments/d1", READ);
    expect(await screen.findByText("This page doesn't exist.", undefined, LONG)).toBeTruthy();
  });

  it("is what My work opens when the server sends a route that does not exist", async () => {
    open("home", READ, (s) => {
      s.inbox.push({ kind: "deployment_approval", title: "Deploy r2 to prod", status: "pending_approval", waiting_on: "you", updated_at: "2026-12-06T07:00:00Z", href: `/explore/${WS}/dbt/p1/deployments/d1` });
    });
    await userEvent.click(await screen.findByRole("link", { name: "Deploy r2 to prod" }, LONG));
    expect(await screen.findByText("This page doesn't exist.", undefined, LONG)).toBeTruthy();
  });

  it("still opens a deployment at the route the server should send", async () => {
    open("home", READ, (s) => {
      s.environments.push(env());
      s.releases.push(release(2), release(1));
      s.deployments.push(deployment("d1"));
      s.inbox.push({ kind: "deployment_approval", title: "Deploy r2 to prod", status: "pending_approval", waiting_on: "you", updated_at: "2026-12-06T07:00:00Z", href: `/explore/${WS}/dbt/deploy/${PROJECT}/deployments/d1` });
    });
    await userEvent.click(await screen.findByRole("link", { name: "Deploy r2 to prod" }, LONG));
    expect(await screen.findByRole("heading", { level: 1, name: "Release r2" }, LONG)).toBeTruthy();
    expect(await screen.findByRole("region", { name: "prod" }, LONG)).toBeTruthy();
  });
});
