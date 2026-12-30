import { mkdirSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import type {
  DbtPlanningIssue,
  DbtPlanningIssueDetail,
  DbtPlanningLabel,
  DbtPlanningMilestone,
  DbtPlanningPerson,
  DbtPlanningUpdateIssue,
} from "../../src/api/generated/model";
import {
  ISSUES,
  LABELS,
  MILESTONES,
  PERSON,
  PR_50,
  ago,
  issue,
  issueDetail,
  milestoneRef,
  subIssues,
} from "../../src/routes/pipelines/planning/__tests__/planData";
import { assertNoAxeViolations } from "./axe";
import { PlanningMock, WS, mockPlanning } from "./planningMock";

/**
 * The issue page (T4b-1: head, description, side column) on the canned planning API:
 * the approved v8 mock, untrusted Markdown, conflicts, side fields, status closing,
 * axe on WCAG 2.2 A/AA, four widths in light and dark, and screenshots next to the mock.
 *
 * Opt-in: EGRET_E2E_PLANNING_MOCK=1 with Vite on EGRET_E2E_BASE_URL (default :5173).
 * EGRET_E2E_SHOTS=<dir> writes the screenshots (deviceScaleFactor 2, 1280 and 360, light and dark).
 */
const ENABLED = process.env.EGRET_E2E_PLANNING_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

interface Clean {
  mock: PlanningMock;
  external: string[];
  consoleErrors: string[];
  pageErrors: string[];
}

const parentRef = (number: number) => {
  const found = ISSUES.find((i) => i.number === number);
  if (!found) throw new Error(`fixture has no issue ${number}`);
  return {
    number: found.number,
    key: found.key,
    title: found.title,
    state: found.state,
    close_reason: found.close_reason,
    status: found.status,
    sub_issues: found.sub_issues,
  };
};

function baseDetail(over: Partial<DbtPlanningIssueDetail> = {}): DbtPlanningIssueDetail {
  return issueDetail({
    number: 3,
    key: "EG-3",
    title: "Book refunds on the day of the order",
    description: "Refunds are booked on the day they are paid. Finance needs them on the day of the order.",
    text_version: 5,
    type: "feature",
    status: "in_progress",
    state: "open",
    close_reason: null,
    parent: parentRef(1),
    sub_issues: subIssues(3, 1),
    assignees: [PERSON.lan, PERSON.minh],
    labels: LABELS.filter((l) => l.name === "finance"),
    milestone: milestoneRef(MILESTONES[0]!),
    author: PERSON.minh,
    pull_requests: [],
    pull_requests_count: 0,
    comments_count: 1,
    created_at: ago(3),
    updated_at: ago(2),
    children: ISSUES.filter((i) => [8, 9].includes(i.number)),
    viewer: { can_edit: true, can_delete: true, can_link: true, can_create_branch: false },
    ...over,
  });
}

function applyDetail(
  detail: DbtPlanningIssueDetail,
  body: DbtPlanningUpdateIssue,
  labels: readonly DbtPlanningLabel[],
  milestones: readonly DbtPlanningMilestone[],
  people: readonly DbtPlanningPerson[],
): DbtPlanningIssueDetail {
  let next = { ...detail };
  if (body.title !== undefined) next.title = body.title ?? "";
  if (body.description !== undefined) next.description = body.description ?? "";
  if (body.title !== undefined || body.description !== undefined) next.text_version = detail.text_version + 1;
  if (body.type !== undefined) next.type = body.type;
  if (body.status !== undefined) {
    const done = body.status === "done";
    next = {
      ...next,
      status: body.status ?? next.status,
      state: done ? "closed" : "open",
      close_reason: done ? "completed" : null,
      closed_at: done ? ago(0) : null,
    };
  }
  if (body.parent !== undefined) next.parent = body.parent === null ? null : parentRef(body.parent);
  if (body.milestone !== undefined) {
    const found = body.milestone === null ? null : milestones.find((m) => m.id === body.milestone) ?? null;
    next.milestone = found ? milestoneRef(found) : null;
  }
  if (body.assignees !== undefined) {
    next.assignees = people.filter((p) => (body.assignees ?? []).includes(p.id));
  }
  if (body.labels !== undefined) {
    next.labels = labels.filter((l) => (body.labels ?? []).includes(l.id));
  }
  return { ...next, updated_at: new Date().toISOString() };
}

function stateful(initial: DbtPlanningIssueDetail) {
  let detail = initial;
  const labels = LABELS.map((l) => ({ ...l }));
  const milestones = MILESTONES.map((m) => ({ ...m }));
  const people = [PERSON.lan, PERSON.minh, PERSON.ha];
  const mock = new PlanningMock();
  mock.labels = labels;
  mock.milestones = milestones;
  mock.people = people;
  mock.issue = () => ({ body: detail });
  mock.patch = (req) => {
    detail = applyDetail(detail, (req.body ?? {}) as DbtPlanningUpdateIssue, labels, milestones, people);
    return { body: detail };
  };
  return {
    mock,
    current: () => detail,
    apply: (body: DbtPlanningUpdateIssue) => {
      detail = applyDetail(detail, body, labels, milestones, people);
      return detail;
    },
  };
}

async function open(
  page: Page,
  options: {
    theme?: "light" | "dark";
    width?: number;
    height?: number;
    mock?: PlanningMock;
    entry?: string;
  } = {},
): Promise<Clean> {
  const { theme = "light", width = 1440, height = 900, mock = new PlanningMock(), entry } = options;
  const external: string[] = [];
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];
  page.on("request", (req) => {
    const u = new URL(req.url());
    if ((u.protocol === "http:" || u.protocol === "https:") && u.origin !== new URL(BASE).origin) {
      external.push(req.url());
    }
  });
  page.on("console", (msg) => {
    if (msg.type() === "error") consoleErrors.push(msg.text());
  });
  page.on("pageerror", (error) => pageErrors.push(error.message));
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
  await mockPlanning(page, mock);
  await page.goto(entry ?? `/pipelines/${WS}/issues/EG-3`);
  return { mock, external, consoleErrors, pageErrors };
}

test.describe("Issue page on the canned planning API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  test("head, safe Markdown and side fields match the mock; opening makes no request to another host", async ({
    page,
  }) => {
    const detail = baseDetail({
      pull_requests: [PR_50],
      pull_requests_count: 1,
      description: [
        "Refunds are booked on the day they are paid. See EG-9 and #9.",
        "",
        "![tracker](https://tracker.example/p.png)",
        "",
        "`EG-9` stays code and [bad](javascript:alert(1)) is not a link.",
        "",
        "<script>window.__pwned = 1</script>",
        "",
        "| a | b |",
        "|---|---|",
        "| 1 | 2 |",
        "",
        "- [x] done",
        "- [ ] open",
      ].join("\n"),
    });
    const server = stateful(detail);
    const clean = await open(page, { mock: server.mock });
    const heading = page.getByRole("heading", { level: 1 });
    await expect(heading).toContainText("Book refunds on the day of the order");
    await expect(heading).toContainText("EG-3");
    await expect(page.locator('[data-name="state"]')).toHaveText("Open");
    await expect(page.getByRole("link", { name: "Parent: Revenue figures Finance can trust" })).toHaveAttribute(
      "href",
      `/pipelines/${WS}/issues/EG-1`,
    );
    await expect(page.getByRole("link", { name: "#50" })).toHaveAttribute("href", `/pipelines/${WS}/changes/p1/50`);
    await expect(page.getByTitle("Sub-issues").filter({ hasText: "1 of 3" })).toBeVisible();
    await expect(page.getByText("minh").first()).toBeVisible();
    await expect(page.getByText(/opened 3 days ago/)).toBeVisible();
    await expect(page.getByRole("link", { name: "EG-9", exact: true })).toHaveAttribute(
      "href",
      `/pipelines/${WS}/issues/EG-9`,
    );
    await expect(page.getByRole("link", { name: "#9", exact: true })).toHaveCount(0);
    await expect(page.getByRole("link", { name: "tracker" })).toHaveAttribute("href", "https://tracker.example/p.png");
    await expect(page.locator('[data-name="Description"] img')).toHaveCount(0);
    await expect(page.locator('[data-name="Description"] table')).toBeVisible();
    await expect(page.locator('[data-name="Description"]').getByRole("checkbox")).toHaveCount(2);
    expect(await page.evaluate(() => (window as unknown as { __pwned?: number }).__pwned)).toBeUndefined();

    // Side column: Assignees, Labels, Type, Projects (name and status), Milestone, Relationships.
    const side = page.getByRole("complementary", { name: "Issue details" });
    await expect(side.getByText("lan", { exact: true })).toBeVisible();
    await expect(side.getByText("finance", { exact: true })).toBeVisible();
    await expect(side.getByText("Feature", { exact: true })).toBeVisible();
    await expect(side.getByRole("link", { name: "Data platform" })).toHaveAttribute("href", `/pipelines/${WS}/board`);
    await expect(side.getByRole("button", { name: /In progress/ })).toBeVisible();
    await expect(side.getByRole("link", { name: "2027-01" })).toHaveAttribute(
      "href",
      `/pipelines/${WS}/issues?q=is%3Aopen%20milestone%3A2027-01`,
    );
    await expect(side.getByRole("link", { name: /Revenue figures Finance can trust/ })).toBeVisible();
    await expect(page.locator('[data-name="Development"]')).toHaveCount(0);

    await assertNoAxeViolations(page, "issue page", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("title edit and a description 409 keep both texts; Keep mine sends the current version", async ({ page }) => {
    const server = stateful(baseDetail({ text_version: 5 }));
    let conflict = true;
    const originalPatch = server.mock.patch;
    server.mock.patch = (req) => {
      const body = (req.body ?? {}) as DbtPlanningUpdateIssue;
      if (conflict && body.description !== undefined) {
        conflict = false;
        return {
          status: 409,
          body: {
            error: "The issue changed.",
            code: "plan_issue_stale",
            details: { current: { title: server.current().title, description: "Their text", version: 2 } },
          },
        };
      }
      return originalPatch(req);
    };
    const clean = await open(page, { mock: server.mock });
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds on the day of the order");

    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const title = page.getByLabel("Title");
    await title.fill("Book refunds the same day");
    await title.press("Enter");
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds the same day");
    expect(server.mock.issueDetailRequests().filter((r) => r.method === "PATCH").at(-1)?.body).toMatchObject({
      title: "Book refunds the same day",
      text_version: 5,
    });

    await page.getByRole("button", { name: "Edit description" }).click();
    const area = page.getByLabel("Description");
    await area.fill("My text");
    await page.getByRole("button", { name: "Save" }).click();
    const conflictBox = page.getByRole("region", { name: "Text conflict" });
    await expect(conflictBox).toBeVisible();
    await expect(conflictBox.getByText("My text")).toBeVisible();
    await expect(conflictBox.getByText("Their text")).toBeVisible();
    await expect(conflictBox.getByRole("button", { name: "Keep mine" })).toBeVisible();
    await expect(conflictBox.getByRole("button", { name: "Use theirs" })).toBeVisible();
    await expect(conflictBox.getByRole("button", { name: "Edit", exact: true })).toBeVisible();

    await conflictBox.getByRole("button", { name: "Keep mine" }).click();
    await expect(page.getByRole("region", { name: "Text conflict" })).toHaveCount(0);
    await expect(page.getByText("My text")).toBeVisible();
    const patchBodies = server.mock.issueDetailRequests().filter((r) => r.method === "PATCH").map((r) => r.body);
    expect(patchBodies.at(-1)).toMatchObject({ description: "My text", text_version: 2 });

    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors.filter((msg) => !msg.includes("409"))).toEqual([]);
    await assertNoAxeViolations(page, "issue after conflict", "[data-page-width]");
  });

  test("side fields set and clear, and Projects status Done closes then leaving Done reopens", async ({ page }) => {
    const server = stateful(
      baseDetail({
        assignees: [],
        labels: [],
        type: null,
        milestone: null,
        parent: null,
        status: "todo",
        state: "open",
        close_reason: null,
        sub_issues: subIssues(3, 1),
      }),
    );
    const clean = await open(page, { mock: server.mock });
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds");

    // Assign yourself.
    await page.getByRole("button", { name: "Assign yourself" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByText("lan")).toBeVisible();
    expect(server.mock.issueDetailRequests().filter((r) => r.method === "PATCH").at(-1)?.body).toMatchObject({
      assignees: [PERSON.lan.id],
    });

    // Add ha from the menu.
    await page.getByRole("button", { name: "Edit assignees" }).click();
    await page.getByRole("menuitemcheckbox", { name: "ha" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByText("ha")).toBeVisible();

    // Labels set, then clear.
    await page.getByRole("button", { name: "Edit labels" }).click();
    await page.getByRole("menuitemcheckbox", { name: "airflow" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByText("airflow")).toBeVisible();
    await page.getByRole("button", { name: "Edit labels" }).click();
    await page.getByRole("menuitemcheckbox", { name: "airflow" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByText("airflow")).toHaveCount(0);

    // Type set and clear.
    await page.getByRole("button", { name: "Edit type" }).click();
    await page.getByRole("menuitemcheckbox", { name: "Bug" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByText("Bug")).toBeVisible();
    await page.getByRole("button", { name: "Edit type" }).click();
    await page.getByRole("menuitemcheckbox", { name: "Bug" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByText("No type")).toBeVisible();

    // Milestone set and clear.
    await page.getByRole("button", { name: "Edit milestone" }).click();
    await page.getByRole("menuitemcheckbox", { name: "2027-02" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByRole("link", { name: "2027-02" })).toBeVisible();
    await page.getByRole("button", { name: "Edit milestone" }).click();
    await page.getByRole("menuitemcheckbox", { name: "2027-02" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByText("No milestone")).toBeVisible();

    // Parent set and remove.
    await page.getByRole("button", { name: "Edit parent" }).click();
    await page.getByRole("menuitemcheckbox", { name: /Revenue figures Finance can trust/ }).click();
    await expect(
      page.getByRole("complementary", { name: "Issue details" }).getByRole("link", { name: /Revenue figures/ }),
    ).toBeVisible();
    await page.getByRole("button", { name: "Edit parent" }).click();
    await page.getByRole("menuitem", { name: "Remove parent" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).getByText("None yet")).toBeVisible();

    // Projects status: Done closes and the badge follows; leaving Done reopens.
    await page.getByRole("button", { name: /Todo/ }).click();
    await page.getByRole("menuitemradio", { name: "Done" }).click();
    await expect(page.locator('[data-name="state"]')).toHaveText("Closed");
    expect(server.mock.issueDetailRequests().filter((r) => r.method === "PATCH").at(-1)?.body).toMatchObject({
      status: "done",
    });
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await page.getByRole("button", { name: /Done/ }).click();
    await page.getByRole("menuitemradio", { name: "In progress" }).click();
    await expect(page.locator('[data-name="state"]')).toHaveText("Open");

    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
    await assertNoAxeViolations(page, "issue after side edits", "[data-page-width]");
  });

  test("keyboard: Edit title, type and Escape closes without saving", async ({ page }) => {
    const clean = await open(page);
    const edit = page.getByRole("button", { name: "Edit", exact: true });
    await edit.focus();
    await page.keyboard.press("Enter");
    const title = page.getByLabel("Title");
    await expect(title).toBeFocused();
    await title.fill("Should not be saved");
    await page.keyboard.press("Escape");
    await expect(page.getByLabel("Title")).toHaveCount(0);
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds on the day of the order");
    expect(clean.external).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("read only has no controls; bad keys and a deleted issue say not found with a link", async ({ page }) => {
    const readOnly = baseDetail({
      viewer: { can_edit: false, can_delete: false, can_link: false, can_create_branch: false },
    });
    const server = stateful(readOnly);
    server.mock.permissions = ["dbt:read", "dbt:plan:read"];
    await mockPlanning(page, server.mock);
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.goto(`/pipelines/${WS}/issues/EG-3`);
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds");
    for (const name of [
      "Edit",
      "New issue",
      "Edit description",
      "Edit assignees",
      "Edit labels",
      "Edit type",
      "Edit milestone",
      "Edit parent",
    ]) {
      await expect(page.getByRole("button", { name })).toHaveCount(0);
    }
    await expect(page.getByRole("button", { name: /In progress/ })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Assign yourself" })).toHaveCount(0);
    await assertNoAxeViolations(page, "read-only issue", "[data-page-width]");

    await page.goto(`/pipelines/${WS}/issues/EG-x`);
    await expect(page.getByRole("heading", { name: "Issue not found" })).toBeVisible();
    await expect(page.getByRole("link", { name: /Issues/i })).toHaveAttribute("href", `/pipelines/${WS}/issues`);

    server.mock.issue = () => ({ status: 404, body: { error: "No such issue", code: "not_found" } });
    await page.goto(`/pipelines/${WS}/issues/EG-99`);
    await expect(page.getByRole("heading", { name: "Issue not found" })).toBeVisible();
    await expect(page.getByRole("link", { name: /Issues/i })).toHaveAttribute("href", `/pipelines/${WS}/issues`);
  });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [360, 768, 1280, 1580]) {
      test(`very long word and 100 sub-issues at ${width}px ${theme}`, async ({ page }) => {
        const longWord = "x".repeat(220);
        const children: DbtPlanningIssue[] = Array.from({ length: 100 }, (_, i) =>
          issue({ number: 1000 + i, key: `EG-${1000 + i}`, title: `Sub-issue ${i + 1}` }),
        );
        const detail = baseDetail({
          title: `A title with ${longWord}`,
          description: `A long word ${longWord} and a link EG-9.`,
          sub_issues: subIssues(100, 37),
          children,
        });
        const server = stateful(detail);
        const clean = await open(page, { theme, width, mock: server.mock });
        await expect(page.getByRole("heading", { level: 1 })).toContainText("A title with");
        const sideways = await page.evaluate(
          () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
        );
        expect(sideways, `the page scrolls sideways at ${width}px`).toBe(false);
        if (width < 1024) {
          const mainBox = await page.locator('[data-name="Description"]').boundingBox();
          const sideBox = await page.getByRole("complementary", { name: "Issue details" }).boundingBox();
          expect(mainBox).not.toBeNull();
          expect(sideBox).not.toBeNull();
          expect(sideBox!.y, "the side column sits under the main column at 360 px").toBeGreaterThan(
            mainBox!.y + mainBox!.height - 1,
          );
        } else {
          const mainBox = await page.locator('[data-name="Description"]').boundingBox();
          const sideBox = await page.getByRole("complementary", { name: "Issue details" }).boundingBox();
          expect(mainBox).not.toBeNull();
          expect(sideBox).not.toBeNull();
          expect(sideBox!.x).toBeGreaterThan(mainBox!.x + 100);
        }
        await assertNoAxeViolations(page, `issue ${theme} ${width}`, "[data-page-width]");
        expect(clean.external).toEqual([]);
        expect(clean.pageErrors).toEqual([]);
        expect(clean.consoleErrors).toEqual([]);
      });
    }
  }
});

test.describe("Issue page screenshots (deviceScaleFactor 2)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.skip(!SHOTS, "set EGRET_E2E_SHOTS to write the screenshots");
  test.use({ deviceScaleFactor: 2 });
  test.setTimeout(120_000);

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 360]) {
      test(`issue ${theme} ${width}`, async ({ page }) => {
        mkdirSync(SHOTS!, { recursive: true });
        const server = stateful(baseDetail());
        await open(page, { theme, width, height: 900, mock: server.mock });
        await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds on the day of the order");
        await assertNoAxeViolations(page, `screenshot issue ${theme} ${width}`, "[data-page-width]");
        await page.screenshot({ path: `${SHOTS!}/ours-issue-${theme}-${width}.png` });
      });
    }
  }
});
