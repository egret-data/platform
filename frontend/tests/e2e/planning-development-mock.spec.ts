import { expect, test, type Page } from "@playwright/test";
import type { DbtPlanningIssueDetail } from "../../src/api/generated/model";
import {
  ISSUES,
  MILESTONES,
  PERSON,
  issueDetail,
  subIssues,
  milestoneRef,
  changeRequest,
  projectDto,
} from "../../src/routes/pipelines/planning/__tests__/planData";
import { FakeDbtServer } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { mockApi } from "./dbtMock";
import { assertNoAxeViolations } from "./axe";
import { PlanningMock, WS, mockPlanning } from "./planningMock";

const ENABLED = process.env.EGRET_E2E_PLANNING_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

const clone = <T,>(value: T): T => JSON.parse(JSON.stringify(value)) as T;

type Clean = {
  server: PlanningMock | FakeDbtServer;
  external: string[];
  consoleErrors: string[];
  pageErrors: string[];
};

async function track(page: Page): Promise<Pick<Clean, "external" | "consoleErrors" | "pageErrors">> {
  const external: string[] = [];
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];
  page.on("request", (req) => {
    const u = new URL(req.url());
    if ((u.protocol === "http:" || u.protocol === "https:") && u.origin !== new URL(BASE).origin) external.push(req.url());
  });
  page.on("console", (msg) => {
    if (msg.type() === "error") consoleErrors.push(msg.text());
  });
  page.on("pageerror", (error) => pageErrors.push(error.message));
  return { external, consoleErrors, pageErrors };
}

async function openIssue(
  page: Page,
  options: { theme?: "light" | "dark"; width?: number; height?: number; mock?: PlanningMock } = {},
): Promise<Clean> {
  const { theme = "light", width = 1440, height = 900, mock = issueMock() } = options;
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
  const tracked = await track(page);
  const server = await mockPlanning(page, mock);
  await page.goto(`/pipelines/${WS}/issues/EG-3`);
  return { server, ...tracked };
}

async function growToFullMain(page: Page) {
  const fullHeight = await page.evaluate(() => {
    const main = document.querySelector("main");
    if (!main) return document.documentElement.scrollHeight;
    const chrome = window.innerHeight - main.clientHeight;
    return Math.min(6000, Math.max(900, main.scrollHeight + chrome));
  });
  const width = page.viewportSize()?.width ?? 1280;
  await page.setViewportSize({ width, height: fullHeight });
  await page.waitForTimeout(50);
}

async function openPr(
  page: Page,
  options: { theme?: "light" | "dark"; width?: number; height?: number; server?: FakeDbtServer; path?: string } = {},
): Promise<Clean> {
  const { theme = "light", width = 1440, height = 900, server = prServer(), path = "/12" } = options;
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
  await mockApi(page, server);
  const tracked = await track(page);
  await page.goto(`/pipelines/${WS}/changes/p1${path}`);
  return { server, ...tracked };
}

function issueMock(over: Partial<DbtPlanningIssueDetail> = {}, mockOver: Partial<PlanningMock> = {}): PlanningMock {
  let detail: DbtPlanningIssueDetail = issueDetail({
    number: 3,
    key: "EG-3",
    title: "Book refunds on the day of the order",
    description: "Refunds are booked on the day they are paid.",
    text_version: 5,
    type: "feature",
    status: "in_progress",
    pull_requests: [],
    pull_requests_count: 0,
    parent: null,
    sub_issues: subIssues(3, 1),
    assignees: [PERSON.minh],
    labels: [],
    milestone: milestoneRef(MILESTONES[0]!),
    author: PERSON.minh,
    children: ISSUES.filter((i) => i.number === 9),
    viewer: { can_edit: true, can_delete: true, can_link: true, can_create_branch: false, branch_projects: null, branch_name: null },
    ...over,
  });
  const mock = new PlanningMock();
  mock.permissions = ["dbt:read", "dbt:plan:read", "dbt:plan:write", "dbt:cr:read"];
  mock.projects = [projectDto({ id: "p1", name: "Core data" }), projectDto({ id: "p2", name: "Ops" })];
  mock.projectChangeRequests = {
    p1: [changeRequest({ id: "cr-50", number: 50, title: "Book refunds on the order day" })],
    p2: [changeRequest({ id: "cr-60", number: 60, title: "Repair the nightly load" })],
  };
  mock.issue = () => ({ body: clone(detail) });
  mock.answer = (req) => {
    const link = /^\/ws\/acme\/dbt\/plan\/issues\/3\/pull-requests\/([^/]+)\/(\d+)$/.exec(req.path);
    if (link && req.method === "PUT") {
      const projectId = link[1]!;
      const number = Number(link[2]);
      const project = mock.projects.find((p) => p.id === projectId) ?? { id: projectId, name: "Core data" };
      const cr = mock.projectChangeRequests[projectId]?.find((c) => c.number === number);
      detail = {
        ...detail,
        pull_requests: [
          {
            project: { id: project.id, name: project.name },
            number,
            title: cr?.title ?? "Book refunds on the order day",
            state: "open",
            delivery: null,
            reverted_by: null,
            from_description: false,
            href: `/pipelines/${WS}/changes/${project.id}/${number}`,
          },
        ],
        pull_requests_count: 1,
      };
      return { body: clone(detail) };
    }
    if (link && req.method === "DELETE") {
      detail = { ...detail, pull_requests: [], pull_requests_count: 0 };
      return { status: 204 };
    }
    return undefined;
  };
  Object.assign(mock, mockOver);
  return mock;
}

function prServer(over: { permissions?: string[]; design?: boolean } = {}): FakeDbtServer {
  const server = new FakeDbtServer({
    permissions:
      over.permissions ?? ["dbt:read", "dbt:plan:read", "dbt:plan:write", "dbt:cr:read", "dbt:design:read"],
  });
  server.seedChangeRequests();
  server.seedReviewGate();
  if (over.design) {
    server.changeRequests[0].design = {
      project_id: "p1",
      name: "refunds",
      title: "Refunds on the order day",
      state: "approved",
      approved_revision: 1,
      approved_by: null,
    };
  }
  return server;
}

test.describe("Issue Development and pull request linked issues", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");

  test("issue: linked pull requests, link and unlink from the menu, later parts hidden", async ({ page }) => {
    const clean = await openIssue(page);
    const dev = page.locator('[data-name="Development"]');
    await expect(dev).toBeVisible();
    await expect(dev).toContainText("No linked pull requests");
    await expect(dev.getByText(/Create a branch/i)).toHaveCount(0);
    await expect(dev.getByText(/stage/i)).toHaveCount(0);
    await dev.getByRole("button", { name: "Edit development" }).click();
    await page.getByLabel("Search pull requests").fill("refund");
    await page.getByRole("menuitemcheckbox", { name: /#50/ }).click();
    await expect(dev.getByRole("link", { name: /#50 Book refunds on the order day/ })).toBeVisible();
    await expect(dev).toContainText("Core data");
    const puts = (clean.server as PlanningMock).requests.filter(
      (r) => r.method === "PUT" && r.path === "/ws/acme/dbt/plan/issues/3/pull-requests/p1/50",
    );
    expect(puts).toHaveLength(1);
    await dev.getByRole("button", { name: "Edit development" }).click();
    const linked = page.getByRole("menuitemcheckbox", { name: /#50/ });
    await expect(linked).toHaveAttribute("aria-checked", "true");
    await linked.click();
    await expect(dev.getByRole("link", { name: /#50/ })).toHaveCount(0);
    expect(
      (clean.server as PlanningMock).requests.filter(
        (r) => r.method === "DELETE" && r.path === "/ws/acme/dbt/plan/issues/3/pull-requests/p1/50",
      ),
    ).toHaveLength(1);
    await assertNoAxeViolations(page, "issue Development", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("issue: a link from the description is checked, disabled and says why", async ({ page }) => {
    const server = issueMock({
      pull_requests: [
        {
          project: { id: "p1", name: "Core data" },
          number: 50,
          title: "Book refunds on the order day",
          state: "open",
          delivery: null,
          reverted_by: null,
          from_description: true,
          href: "/pipelines/acme/changes/p1/50",
        },
      ],
      pull_requests_count: 1,
    });
    await openIssue(page, { mock: server });
    const dev = page.locator('[data-name="Development"]');
    await dev.getByRole("button", { name: "Edit development" }).click();
    const option = page.getByRole("menuitemcheckbox", { name: /#50/ });
    await expect(option).toHaveAttribute("aria-checked", "true");
    await expect(option).toBeDisabled();
    await expect(page.getByText("Linked by the description. Edit it to remove the link.")).toBeVisible();
  });

  test("issue: without cr:read only the count; without a connection says why", async ({ page }) => {
    const hidden = issueMock({ pull_requests: null, pull_requests_count: 2 });
    hidden.permissions = ["dbt:read", "dbt:plan:read", "dbt:plan:write"];
    await openIssue(page, { mock: hidden });
    const dev = page.locator('[data-name="Development"]');
    await expect(dev).toContainText("2 linked pull requests");
    await expect(dev.getByRole("button", { name: "Edit development" })).toHaveCount(0);
    await expect(dev.getByRole("link", { name: /#/ })).toHaveCount(0);
  });

  test("issue: an empty search in the pull request menu says so", async ({ page }) => {
    await openIssue(page);
    const dev = page.locator('[data-name="Development"]');
    await dev.getByRole("button", { name: "Edit development" }).click();
    await page.getByLabel("Search pull requests").fill("no-such-pull-request");
    await expect(page.getByText("Nothing to choose")).toHaveCount(1);
  });

  test("issue: a failed pull request list shows its error instead of Nothing to choose", async ({ page }) => {
    const server = issueMock();
    const original = server.answer;
    server.answer = (req) => {
      if (req.method === "GET" && /^\/ws\/acme\/dbt\/projects\/[^/]+\/change-requests$/.test(req.path)) {
        return { status: 503, body: { error: "The pull requests are unavailable.", code: "unavailable" } };
      }
      return original?.(req);
    };
    const clean = await openIssue(page, { mock: server });
    const dev = page.locator('[data-name="Development"]');
    await dev.getByRole("button", { name: "Edit development" }).click();
    await expect(page.getByRole("alert")).toHaveText("The pull requests are unavailable.");
    await expect(page.getByText("Nothing to choose")).toHaveCount(0);
    expect(clean.pageErrors).toEqual([]);
  });

  test("issue: without a GitHub connection says why and offers no link", async ({ page }) => {
    const server = issueMock({
      pull_requests: [],
      pull_requests_count: 0,
      viewer: { can_edit: true, can_delete: true, can_link: false, can_create_branch: false, branch_projects: null, branch_name: null },
    });
    await openIssue(page, { mock: server });
    const dev = page.locator('[data-name="Development"]');
    await expect(dev).toContainText("No dbt project here has a GitHub connection, so no pull request can be linked.");
    await expect(dev.getByRole("button", { name: "Edit development" })).toHaveCount(0);
  });

  test("pull request: linked issues, add and unlink, timeline events, design card stays", async ({ page }) => {
    const server = prServer({ design: true });
    server.addPlanIssue(3, "Book refunds on the day of the order");
    server.addPlanIssue(9, "Change fct_revenue");
    server.seedPlanLinks(12, [{ issue: { number: 9, title: "Change fct_revenue" } }]);
    server.crEvents.get(12)!.push(
      {
        id: "e6",
        kind: "issue_linked",
        at: "2026-12-08T07:41:00Z",
        data: { issue: { number: 9, key: "EG-9", title: "Change fct_revenue", state: "open", close_reason: null } },
        actor: { id: "u2", display_name: "Minh Pham" },
      },
      {
        id: "e7",
        kind: "issue_unlinked",
        at: "2026-12-08T07:42:00Z",
        data: { issue: { number: 8, key: "EG-8", title: "Agree on the rule with Finance", state: "closed", close_reason: "completed" } },
        actor: { id: "u2", display_name: "Minh Pham" },
      },
    );
    const clean = await openPr(page, { server });
    await expect(page.locator('[data-name="Linked issues"]').getByRole("heading", { name: "Development" })).toBeVisible();
    await expect(page.getByText("Successfully merging this pull request may close these issues.")).toBeVisible();
    await expect(page.locator('[data-name="Linked issues"]').getByRole("link", { name: /EG-9 Change fct_revenue/ })).toBeVisible();
    await expect(page.getByTestId("cr-design-card")).toBeVisible();
    const timeline = page.getByTestId("cr-timeline");
    await expect(timeline).toContainText("linked an issue that may be closed by this pull request");
    await expect(timeline.getByRole("link", { name: /EG-9 Change fct_revenue/ })).toBeVisible();
    await expect(timeline).toContainText("Agree on the rule with Finance");
    await page.getByRole("button", { name: "Link an issue" }).click();
    await page.getByLabel("Search issues").fill("refund");
    await page.getByRole("button", { name: /EG-3 Book refunds/ }).click();
    await expect(page.getByRole("link", { name: /EG-3 Book refunds on the day of the order/ })).toBeVisible();
    expect(server.calls.some((c) => c.method === "PUT" && c.path === "/api/ws/acme/dbt/plan/issues/3/pull-requests/p1/12")).toBe(true);
    await page.getByRole("button", { name: "Unlink EG-3" }).click();
    await expect(page.getByRole("link", { name: /EG-3 Book refunds/ })).toHaveCount(0);
    expect(server.calls.some((c) => c.method === "DELETE" && c.path === "/api/ws/acme/dbt/plan/issues/3/pull-requests/p1/12")).toBe(true);
    await assertNoAxeViolations(page, "pull request linked issues", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("pull request: merged shows its closed issues", async ({ page }) => {
    const merged = prServer();
    merged.addPlanIssue(7, "Test that revenue is never negative", { state: "closed", close_reason: "completed", status: "done" });
    merged.seedPlanLinks(10, [{ issue: { number: 7, title: "Test that revenue is never negative", state: "closed", close_reason: "completed" } }]);
    await openPr(page, { server: merged, path: "/10" });
    await expect(page.getByRole("link", { name: /EG-7 Test that revenue is never negative/ })).toBeVisible();
    await expect(page.getByText("These issues were closed by this pull request.")).toBeVisible();
    await expect(page.getByText("Successfully merging this pull request may close these issues.")).toHaveCount(0);
  });

  test("pull request: merged with still open issues does not say they were closed, and no links has no sentence", async ({ page }) => {
    const merged = prServer();
    merged.addPlanIssue(9, "Change fct_revenue");
    merged.seedPlanLinks(10, [{ issue: { number: 9, title: "Change fct_revenue" } }]);
    await openPr(page, { server: merged, path: "/10" });
    await expect(page.getByText("These issues were not closed by this pull request.")).toBeVisible();
    await expect(page.getByText("These issues were closed by this pull request.")).toHaveCount(0);
  });

  test("pull request: merged with no linked issues has no closing sentence", async ({ page }) => {
    const merged = prServer();
    merged.seedPlanLinks(10, []);
    await openPr(page, { server: merged, path: "/10" });
    await expect(page.getByText("No linked issues.")).toBeVisible();
    await expect(page.getByText(/closed by this pull request|may close these issues/)).toHaveCount(0);
  });

  test("pull request: without plan:read the block and its events are left out", async ({ page }) => {
    const hidden = prServer({ permissions: ["dbt:read", "dbt:cr:read"] });
    hidden.crEvents.get(12)!.push({
      id: "e6",
      kind: "issue_linked",
      at: "2026-12-08T07:41:00Z",
      data: { issue: { number: 9, key: "EG-9", title: "Change fct_revenue", state: "open", close_reason: null, status: "todo" } },
    });
    await openPr(page, { server: hidden, path: "/12" });
    await expect(page.locator('[data-name="Linked issues"]').getByRole("heading", { name: "Development" })).toHaveCount(0);
    await expect(page.getByText(/linked an issue that may be closed/i)).toHaveCount(0);
  });

  test("screenshots and axe at 1280 and 360, light and dark", async ({ page }) => {
    test.skip(!SHOTS, "set EGRET_E2E_SHOTS to write the screenshots");
    test.setTimeout(180_000);
    for (const theme of ["light", "dark"] as const) {
      for (const width of [1280, 360]) {
        const issue = await openIssue(page, { theme, width, height: 900 });
        await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
        await assertNoAxeViolations(page, `issue development ${theme} ${width}`, "[data-page-width]");
        expect(await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)).toBe(false);
        await growToFullMain(page);
        await page.screenshot({ path: `${SHOTS!}/ours-issue-${theme}-${width}.png`, fullPage: true });
        expect(issue.external).toEqual([]);
        expect(issue.pageErrors).toEqual([]);
        expect(issue.consoleErrors).toEqual([]);

        const server = prServer({ design: true });
        server.addPlanIssue(9, "Change fct_revenue");
        server.seedPlanLinks(12, [{ issue: { number: 9, title: "Change fct_revenue" } }]);
        const pr = await openPr(page, { theme, width, height: 900, server });
        await expect(page.locator('[data-name="Linked issues"]').getByRole("heading", { name: "Development" })).toBeVisible();
        await assertNoAxeViolations(page, `pull request linked issues ${theme} ${width}`, "[data-page-width]");
        expect(await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)).toBe(false);
        await growToFullMain(page);
        await page.screenshot({ path: `${SHOTS!}/ours-pr-${theme}-${width}.png`, fullPage: true });
        expect(pr.external).toEqual([]);
        expect(pr.pageErrors).toEqual([]);
        expect(pr.consoleErrors).toEqual([]);
      }
    }
  });
});

/** Three merged pull requests of one dbt project, one for each stage that is said. */
function stageMock(): PlanningMock {
  const pull = (number: number, title: string, delivery: "production" | "staging" | "reverted", by: number | null) => ({
    project: { id: "p1", name: "Core data" },
    number,
    title,
    state: "merged" as const,
    delivery,
    reverted_by: by,
    from_description: true,
    href: `/pipelines/${WS}/changes/p1/${number}`,
  });
  const mock = issueMock({
    pull_requests: [
      pull(45, "Add not_negative test to fct_revenue", "production", null),
      pull(50, "Book refunds on the order day", "staging", null),
      pull(52, "Load exchange rates every day", "reverted", 55),
    ],
    pull_requests_count: 3,
    children: [
      {
        ...ISSUES.find((i) => i.number === 9)!,
        pull_requests: [pull(45, "Add not_negative test to fct_revenue", "production", null)],
        pull_requests_count: 1,
      },
    ],
  });
  mock.projects = [projectDto({ id: "p1", name: "Core data" })];
  return mock;
}

test.describe("Where a linked pull request is running", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.use({ deviceScaleFactor: 2 });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 360]) {
      test(`Development and Sub-issues name the stage, ${theme} ${width}`, async ({ page }) => {
        const clean = await openIssue(page, { theme, width, mock: stageMock() });
        const dev = page.locator('[data-name="Development"]');
        await expect(dev.getByText("#45 · Live in production")).toBeVisible();
        await expect(dev.getByText("#50 · In staging")).toBeVisible();
        await expect(dev.getByText("#52 · Reverted by #55")).toBeVisible();
        const sub = page.locator('[data-name="Sub-issues"]').getByRole("link", { name: "Merged, live in production, #45" });
        await expect(sub).toHaveText("#45");
        await assertNoAxeViolations(page, `issue stages ${theme} ${width}`, "[data-page-width]");
        expect(await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)).toBe(false);
        if (SHOTS) await dev.screenshot({ path: `${SHOTS}/stage-development-${theme}-${width}.png` });
        expect(clean.external).toEqual([]);
        expect(clean.pageErrors).toEqual([]);
        expect(clean.consoleErrors).toEqual([]);
      });
    }
  }
});

const BRANCH = "3-book-refunds-on-the-day-of-the-order";

/** An issue with no pull request and no branch yet; the first name is taken, as GitHub would say. */
function branchMock(): PlanningMock {
  const base = issueMock({
    viewer: {
      can_edit: true,
      can_delete: true,
      can_link: true,
      can_create_branch: true,
      branch_projects: [{ id: "p1", name: "Core data" }],
      branch_name: BRANCH,
    },
  });
  base.permissions = ["dbt:read", "dbt:develop", "dbt:plan:read", "dbt:plan:write", "dbt:cr:read", "dbt:cr:create"];
  base.projects = [projectDto({ id: "p1", name: "Core data" })];
  const issue = base.issue;
  const made: { name: string }[] = [];
  base.issue = (req) => {
    const reply = issue(req) as { body: DbtPlanningIssueDetail };
    const branches = made.map((b) => ({
      project: { id: "p1", name: "Core data" },
      name: b.name,
      git_command: `git fetch && git switch ${b.name}`,
      studio_href: null,
    }));
    return { body: { ...reply.body, branches } };
  };
  const answer = base.answer!;
  base.answer = (req) => {
    if (req.method === "DELETE" && req.path === "/ws/acme/dbt/plan/issues/3/branches") {
      const { name } = req.body as { name: string };
      made.splice(made.findIndex((b) => b.name === name), 1);
      return { status: 204, body: null };
    }
    if (req.method === "POST" && req.path === "/ws/acme/dbt/plan/issues/3/branches") {
      const { name } = req.body as { name: string };
      if (name === "taken") {
        return {
          status: 409,
          body: { error: "A branch with this name already exists. Choose another name.", code: "plan_branch_exists" },
        };
      }
      made.push({ name });
      return { status: 201, body: {} };
    }
    return answer(req);
  };
  return base;
}

test.describe("Create a branch from an issue", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.use({ deviceScaleFactor: 2, permissions: ["clipboard-read", "clipboard-write"] });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 390]) {
      test(`keyboard only: refused name, then the branch and its pull request, ${theme} ${width}`, async ({ page }) => {
        const clean = await openIssue(page, { theme, width, mock: branchMock() });
        const dev = page.locator('[data-name="Development"]');
        const trigger = dev.getByRole("button", { name: "Create a branch" });
        await trigger.focus();
        await page.keyboard.press("Enter");
        const dialog = page.getByRole("dialog");
        const field = dialog.getByLabel("Branch name");
        await expect(field).toBeFocused();
        await expect(field).toHaveValue(BRANCH);
        await page.keyboard.press("Escape");
        await expect(trigger).toBeFocused();

        await page.keyboard.press("Enter");
        await field.fill("taken");
        await page.keyboard.press("Enter");
        await expect(dialog.getByRole("alert")).toHaveText("A branch with this name already exists. Choose another name.");
        await expect(field).toHaveValue("taken");
        await assertNoAxeViolations(page, `create branch dialog ${theme} ${width}`, "[role=dialog]");
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/branch-dialog-${theme}-${width}.png` });

        await field.fill(BRANCH);
        await page.keyboard.press("Enter");
        const copy = dev.getByRole("button", { name: `Copy git command for ${BRANCH}` });
        await expect(copy).toBeFocused();
        await expect(dev.getByRole("button", { name: "Create a branch" })).toBeVisible();
        await expect(dev.getByText("Removing a branch from this issue keeps it on GitHub.")).toBeVisible();
        await assertNoAxeViolations(page, `issue with a branch ${theme} ${width}`, "[data-page-width]");
        expect(await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)).toBe(false);
        if (SHOTS) {
          await growToFullMain(page);
          await page.screenshot({ path: `${SHOTS}/branch-issue-${theme}-${width}.png`, fullPage: true });
        }

        await copy.focus();
        await page.keyboard.press("Enter");
        expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(`git fetch && git switch ${BRANCH}`);
        await expect(dev.getByRole("link", { name: "Open in Studio" })).toHaveCount(0);
        await dev.getByRole("button", { name: "Create pull request" }).click();
        await expect(page.getByRole("dialog").getByLabel("Description (optional)")).toHaveValue("Closes EG-3");
        await page.keyboard.press("Escape");
        await expect(page.getByRole("dialog")).toHaveCount(0);

        await dev.getByRole("button", { name: `Remove ${BRANCH} from this issue` }).focus();
        await page.keyboard.press("Enter");
        await expect(copy).toHaveCount(0);
        await expect(trigger).toBeFocused();
        expect(clean.external).toEqual([]);
        expect(clean.pageErrors).toEqual([]);
        // The refused creation is the one failed request this page is meant to have.
        expect(clean.consoleErrors.filter((e) => !e.includes("409"))).toEqual([]);
      });
    }
  }
});
