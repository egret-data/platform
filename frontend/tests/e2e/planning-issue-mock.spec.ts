import { mkdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test, type Page } from "@playwright/test";
import type {
  DbtPlanningIssue,
  DbtPlanningIssueDetail,
  DbtPlanningLabel,
  DbtPlanningMilestone,
  DbtPlanningPerson,
  DbtPlanningTimelineEntry,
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
  issuePage,
  milestoneRef,
  subIssues,
  timelineEntry,
  timelinePage,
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

const TIMELINE_FIXTURE = JSON.parse(
  readFileSync(
    resolve(dirname(fileURLToPath(import.meta.url)), "../../../crates/egret-dbt/tests/fixtures/plan_timeline.json"),
    "utf8",
  ),
) as DbtPlanningTimelineEntry[];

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
    children: ISSUES.filter((i) => [8, 9, 10].includes(i.number)),
    viewer: { can_edit: true, can_delete: true, can_link: true, can_create_branch: false, branch_projects: null, branch_name: null },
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
      close_reason: done ? (body.close_reason ?? "completed") : null,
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
  let timelineEntries: DbtPlanningTimelineEntry[] = TIMELINE_FIXTURE.map((entry) => ({
    ...entry,
    can_edit: false,
    can_delete: false,
  }));
  let seq = 0;
  const labels = LABELS.map((l) => ({ ...l }));
  const milestones = MILESTONES.map((m) => ({ ...m }));
  const people = [PERSON.lan, PERSON.minh, PERSON.ha];
  const mock = new PlanningMock();
  mock.labels = labels;
  mock.milestones = milestones;
  mock.people = people;
  mock.issues = (req) => {
    const q = (req.query.get("q") ?? "").toLowerCase();
    if (q.includes("rates")) return { body: issuePage([ISSUES[3]!], 6, 2) };
    return { body: issuePage(ISSUES, 6, 2) };
  };
  mock.issue = () => ({ body: detail });
  mock.timeline = () => ({ body: timelinePage(timelineEntries) });
  mock.comment = (req) => {
    const body = (req.body ?? {}) as { body_md?: string };
    seq += 1;
    const entry = timelineEntry({
      id: `new-${seq}`,
      kind: "comment",
      actor: PERSON.lan,
      body_md: body.body_md ?? "",
      created_at: ago(0),
      can_edit: true,
      can_delete: true,
    });
    timelineEntries = [...timelineEntries, entry];
    detail = { ...detail, comments_count: detail.comments_count + 1 };
    return { status: 201, body: entry };
  };
  mock.updateComment = (req) => {
    const id = /\/comments\/([^/]+)$/.exec(req.path)?.[1];
    const body = (req.body ?? {}) as { body_md?: string };
    timelineEntries = timelineEntries.map((entry) =>
      entry.id === id ? { ...entry, body_md: body.body_md ?? "", edited_at: ago(0) } : entry,
    );
    return { body: timelineEntries.find((entry) => entry.id === id)! };
  };
  mock.deleteComment = (req) => {
    const id = /\/comments\/([^/]+)$/.exec(req.path)?.[1];
    timelineEntries = timelineEntries.map((entry) =>
      entry.id === id ? { ...entry, deleted: true, body_md: null, can_edit: false, can_delete: false } : entry,
    );
    return { status: 204 };
  };
  mock.patch = (req) => {
    const body = (req.body ?? {}) as DbtPlanningUpdateIssue;
    const n = Number(/\/issues\/(\d+)$/.exec(req.path)?.[1]);
    if (n === detail.number) {
      detail = applyDetail(detail, body, labels, milestones, people);
      return { body: detail };
    }
    if (body.parent !== undefined) {
      const existing = detail.children.find((c) => c.number === n) ?? ISSUES.find((i) => i.number === n);
      if (body.parent === null) {
        detail = {
          ...detail,
          children: detail.children.filter((c) => c.number !== n),
          sub_issues: { ...detail.sub_issues, total: Math.max(0, detail.sub_issues.total - 1) },
        };
      } else if (body.parent === detail.number && existing && !detail.children.some((c) => c.number === n)) {
        detail = {
          ...detail,
          children: [...detail.children, { ...existing, parent: detail.number }],
          sub_issues: { ...detail.sub_issues, total: detail.sub_issues.total + 1 },
        };
      }
      const ref = body.parent === null ? null : parentRef(body.parent);
      return { body: issueDetail({ ...(existing ?? issue({ number: n, key: `EG-${n}` })), parent: ref }) };
    }
    return { status: 404, body: { error: "not mocked", code: "not_found" } };
  };
  return {
    mock,
    current: () => detail,
    apply: (body: DbtPlanningUpdateIssue) => {
      detail = applyDetail(detail, body, labels, milestones, people);
      return detail;
    },
    setTimeline: (entries: DbtPlanningTimelineEntry[]) => {
      timelineEntries = entries;
    },
    timeline: () => timelineEntries,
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
    await expect(page.locator('[data-name="chip #50"]')).toHaveAttribute("href", `/pipelines/${WS}/changes/p1/50`);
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
    await expect(page.locator('[data-name="Development"]')).toBeVisible();
    await expect(page.locator('[data-name="Development"]')).toContainText("1 linked pull request");
    await expect(page.locator('[data-name="Development"]')).not.toContainText(/Create a branch/i);

    await assertNoAxeViolations(page, "issue page", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  for (const theme of ["light", "dark"] as const) {
    test(`Markdown blocks sit 16 px apart in the description and a comment, and task lists have no bullet (${theme})`, async ({
      page,
    }) => {
      const detail = baseDetail({
        description: [
          "Before paragraph.",
          "",
          "| a | b |",
          "|---|---|",
          "| 1 | 2 |",
          "",
          "- [x] done",
          "- [ ] open",
          "",
          "```",
          "const x = 1;",
          "```",
          "",
          "After paragraph.",
        ].join("\n"),
      });
      const server = stateful(detail);
      server.setTimeline([
        timelineEntry({
          id: "comment-blocks",
          kind: "comment",
          body_md: "Comment paragraph one.\n\nComment paragraph two.",
        }),
      ]);
      const clean = await open(page, { mock: server.mock, theme });
      await expect(page.locator('[data-name="Description"] table')).toBeVisible();
      await expect(page.locator('[data-name="comment comment-blocks"]')).toContainText("Comment paragraph two.");
      const blocks = await page.evaluate(() => {
        const desc = document.querySelector('[data-name="Description"]')!;
        const root = Array.from(desc.querySelectorAll("div")).find((el) => el.classList.contains("break-words"))!;
        const rr = root.getBoundingClientRect();
        const kids = Array.from(root.children).map((el) => {
          const r = el.getBoundingClientRect();
          const s = getComputedStyle(el);
          return {
            tag: el.tagName.toLowerCase(),
            top: r.top,
            bottom: r.bottom,
            marginTop: s.marginTop,
            marginBottom: s.marginBottom,
          };
        });
        const ul = root.querySelector("ul")!;
        const li = root.querySelector("li")!;
        const comment = document.querySelector('[data-name="comment comment-blocks"]')!;
        const croot = Array.from(comment.querySelectorAll("div")).find((el) => el.classList.contains("break-words"))!;
        const crr = croot.getBoundingClientRect();
        const ckids = Array.from(croot.children).map((el) => {
          const r = el.getBoundingClientRect();
          return { top: r.top, bottom: r.bottom };
        });
        return {
          rootTop: rr.top,
          rootBottom: rr.bottom,
          kids,
          taskListStyle: getComputedStyle(ul).listStyleType,
          taskItemStyle: getComputedStyle(li).listStyleType,
          commentTop: crr.top,
          commentBottom: crr.bottom,
          ckids,
        };
      });
      expect(blocks.kids.map((k) => k.tag)).toEqual(["p", "div", "ul", "pre", "p"]);
      expect(Math.abs(blocks.kids[0]!.top - blocks.rootTop)).toBeLessThanOrEqual(1);
      expect(Math.abs(blocks.rootBottom - blocks.kids.at(-1)!.bottom)).toBeLessThanOrEqual(1);
      for (let i = 1; i < blocks.kids.length; i++) {
        const gap = blocks.kids[i]!.top - blocks.kids[i - 1]!.bottom;
        expect(gap, `gap before ${blocks.kids[i]!.tag}`).toBeGreaterThanOrEqual(15);
        expect(gap, `gap before ${blocks.kids[i]!.tag}`).toBeLessThanOrEqual(17);
      }
      expect(blocks.taskListStyle).toBe("none");
      expect(blocks.taskItemStyle).toBe("none");
      expect(blocks.ckids).toHaveLength(2);
      expect(Math.abs(blocks.ckids[0]!.top - blocks.commentTop)).toBeLessThanOrEqual(1);
      expect(Math.abs(blocks.commentBottom - blocks.ckids[1]!.bottom)).toBeLessThanOrEqual(1);
      const commentGap = blocks.ckids[1]!.top - blocks.ckids[0]!.bottom;
      expect(commentGap).toBeGreaterThanOrEqual(15);
      expect(commentGap).toBeLessThanOrEqual(17);
      expect(clean.external).toEqual([]);
      expect(clean.pageErrors).toEqual([]);
      expect(clean.consoleErrors).toEqual([]);
    });
  }

  test("a hostile description and comment stay plain text and Edit and Delete work", async ({ page }) => {
    const hostileDepth = "    ```\n\n" + ">".repeat(2000) + "a";
    const hostileCells = "a|".repeat(200) + "\n" + "-|".repeat(200) + "\n" + "x\n".repeat(300);
    const server = stateful(baseDetail({ description: hostileDepth }));
    server.setTimeline([
      timelineEntry({
        id: "hostile",
        kind: "comment",
        actor: PERSON.lan,
        body_md: hostileCells,
        can_edit: true,
        can_delete: true,
      }),
    ]);
    const clean = await open(page, { mock: server.mock });
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds on the day of the order");
    const desc = page.locator('[data-name="Description"]');
    await expect(desc).toContainText("shown as plain text.");
    await expect(desc.locator("blockquote")).toHaveCount(0);
    await desc.getByRole("button", { name: "Edit description" }).click();
    await expect(page.getByRole("textbox", { name: "Description" })).toHaveValue(hostileDepth);
    await desc.getByRole("button", { name: "Cancel" }).click();

    const own = page.locator('[data-name="comment hostile"]');
    await expect(own).toContainText("shown as plain text.");
    await expect(own.locator("table")).toHaveCount(0);
    await own.getByRole("button", { name: "Edit comment" }).click();
    await expect(own.getByRole("textbox", { name: "Edit comment" })).toHaveValue(hostileCells);
    await own.getByRole("button", { name: "Cancel" }).click();
    await own.getByRole("button", { name: "Delete comment" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete" }).click();
    await expect(page.locator('[data-name="comment deleted"]')).toHaveCount(1);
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
      viewer: { can_edit: false, can_delete: false, can_link: false, can_create_branch: false, branch_projects: null, branch_name: null },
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
      "Create sub-issue",
      "Add existing issue",
      "Comment",
      "Close issue",
      "Reopen issue",
      "More actions",
      "Edit comment",
      "Delete comment",
    ]) {
      await expect(page.getByRole("button", { name })).toHaveCount(0);
    }
    await expect(page.getByRole("button", { name: /In progress/ })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Assign yourself" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: /Remove EG-/ })).toHaveCount(0);
    await assertNoAxeViolations(page, "read-only issue", "[data-page-width]");

    await page.goto(`/pipelines/${WS}/issues/EG-x`);
    await expect(page.getByRole("heading", { name: "Issue not found" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Back to issues" })).toHaveAttribute("href", `/pipelines/${WS}/issues`);

    server.mock.issue = () => ({ status: 404, body: { error: "No such issue", code: "not_found" } });
    await page.goto(`/pipelines/${WS}/issues/EG-99`);
    await expect(page.getByRole("heading", { name: "Issue not found" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Back to issues" })).toHaveAttribute("href", `/pipelines/${WS}/issues`);
  });

  test("sub-issues: search leaves out self, parent and descendants; remove, refusal and create", async ({ page }) => {
    const server = stateful(baseDetail());
    const created = issueDetail({
      number: 11,
      key: "EG-11",
      title: "A new sub task",
      description: "",
      parent: parentRef(3),
      type: "task",
    });
    server.mock.create = (req) => {
      const body = (req.body ?? {}) as { title?: string; parent?: number; type?: string };
      return { status: 201, body: { ...created, title: body.title ?? created.title } };
    };
    const originalIssue = server.mock.issue;
    server.mock.issue = (req) => {
      if (req.path.endsWith("/issues/11")) return { body: created };
      return originalIssue(req);
    };
    const clean = await open(page, { mock: server.mock });
    const section = page.locator('[data-name="Sub-issues"]');
    await expect(section.getByRole("link", { name: "Change fct_revenue" })).toHaveAttribute(
      "href",
      `/pipelines/${WS}/issues/EG-9`,
    );
    await expect(section.getByTitle("Sub-issues")).toHaveText("1 of 3");
    await expect(page.locator("header").getByTitle("Sub-issues")).toHaveText("1 / 3");

    await section.getByRole("button", { name: "Remove EG-10 from sub-issues" }).click();
    await expect(section.locator('[data-name="sub EG-10"]')).toHaveCount(0);

    await section.getByRole("button", { name: "Add existing issue" }).click();
    const search = page.getByRole("textbox", { name: "Search issues to add" });
    await expect(page.getByRole("menuitem", { name: /Load exchange rates every day/ })).toBeVisible();
    for (const name of [/Book refunds on the day of the order/, /Revenue figures Finance can trust/, /Change fct_revenue/]) {
      await expect(page.getByRole("menuitem", { name })).toHaveCount(0);
    }
    await search.fill("rates");
    await expect(page.getByRole("menuitem", { name: /Load exchange rates every day/ })).toBeVisible();
    await page.getByRole("menuitem", { name: /Load exchange rates every day/ }).click();
    await expect(section.locator('[data-name="sub EG-4"]')).toBeVisible();

    const originalPatch = server.mock.patch;
    server.mock.patch = (req) => {
      const body = (req.body ?? {}) as DbtPlanningUpdateIssue;
      if (body.parent !== undefined && /\/issues\/\d+$/.test(req.path) && !req.path.endsWith("/issues/3")) {
        return { status: 409, body: { error: "", code: "plan_children_limit" } };
      }
      return originalPatch(req);
    };
    await section.getByRole("button", { name: "Add existing issue" }).click();
    await page.getByRole("menuitem", { name: /Nightly import from the bank fails on Mondays/ }).click();
    await expect(section.getByRole("alert")).toHaveText("An issue can have at most 100 sub-issues.");

    await section.getByRole("button", { name: "Create sub-issue" }).click();
    const dialog = page.getByRole("dialog", { name: "Create sub-issue" });
    await expect(dialog.getByRole("combobox")).toContainText("Task");
    await dialog.getByLabel("Add a title").fill("A new sub task");
    await dialog.getByRole("button", { name: "Create" }).click();
    await expect(page).toHaveURL(new RegExp(`/pipelines/${WS}/issues/EG-11$`));
    await expect(page.getByRole("heading", { level: 1 })).toContainText("A new sub task");
    expect(server.current().state).toBe("open");

    await assertNoAxeViolations(page, "issue with sub-issues", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors.filter((msg) => !msg.includes("409"))).toEqual([]);
  });

  test("timeline shows all 18 events and comments; edits and deletes an own comment; deleted keeps its place", async ({
    page,
  }) => {
    const server = stateful(baseDetail());
    server.setTimeline([
      ...TIMELINE_FIXTURE.map((entry) => ({ ...entry, can_edit: false, can_delete: false })),
      timelineEntry({
        id: "own",
        kind: "comment",
        actor: PERSON.lan,
        body_md: "Original **bold** text",
        can_edit: true,
        can_delete: true,
      }),
    ]);
    const clean = await open(page, { mock: server.mock });
    const section = page.locator('[data-name="Activity"]');
    await expect(section.locator('[data-name^="event "]')).toHaveCount(18);
    for (const row of await section.locator('[data-name^="event "]').all()) {
      await expect(row.locator("svg").first()).toBeVisible();
    }
    await expect(section).toContainText("Minh added label urgent");
    await expect(section).toContainText("Lan closed this as completed in #50");
    await expect(section).toContainText("Minh created the branch 9-change-fct-revenue");
    await expect(section).toContainText("removed the branch");
    await expect(section).toContainText("This comment was deleted.");

    const own = section.locator('[data-name="comment own"]');
    await expect(own).toContainText("Original");
    await own.getByRole("button", { name: "Edit comment" }).click();
    const editor = section.getByRole("textbox", { name: "Edit comment" });
    await editor.fill("Edited text");
    await section.getByRole("button", { name: "Save", exact: true }).click();
    await expect(section.locator('[data-name="comment own"]')).toContainText("Edited text");

    await section.locator('[data-name="comment own"]').getByRole("button", { name: "Delete comment" }).click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText("Delete this comment?");
    await dialog.getByRole("button", { name: "Delete" }).click();
    await expect(section.locator('[data-name="comment deleted"]')).toHaveCount(2);

    await assertNoAxeViolations(page, "issue timeline", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("timeline events sit with the mock's spacing", async ({ page }) => {
    const server = stateful(baseDetail());
    const events = TIMELINE_FIXTURE.filter((entry) => entry.kind === "event");
    server.setTimeline(events);
    await open(page, { mock: server.mock });
    const section = page.locator('[data-name="Activity"]');
    const rows = section.locator('[data-name^="event "]');
    await expect(rows).toHaveCount(events.length);
    await rows.first().waitFor();
    const gaps = await section.evaluate((el) => {
      const items = [...el.querySelectorAll<HTMLElement>('[data-name^="event "]')];
      return items.slice(1).map((item, i) => Math.round(item.getBoundingClientRect().top - items[i]!.getBoundingClientRect().bottom));
    });
    expect(gaps.length).toBeGreaterThan(0);
    expect(gaps.every((gap) => Math.abs(gap) <= 1)).toBe(true);
  });

  test("timeline loads the next page from the cursor", async ({ page }) => {
    const server = stateful(baseDetail());
    const first = TIMELINE_FIXTURE.slice(0, 5);
    const second = TIMELINE_FIXTURE.slice(5, 8);
    const cursors: string[] = [];
    server.mock.timeline = (req) => {
      const cursor = req.query.get("cursor");
      if (cursor) {
        cursors.push(cursor);
        return { body: timelinePage(second, null) };
      }
      return { body: timelinePage(first, "c2") };
    };
    const clean = await open(page, { mock: server.mock });
    const section = page.locator('[data-name="Activity"]');
    await expect(section.locator('[data-name^="event "]')).toHaveCount(5);
    await section.getByRole("button", { name: "Show more entries" }).click();
    await expect(section.locator('[data-name^="event "]')).toHaveCount(8);
    expect(cursors).toEqual(["c2"]);
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
  });

  test("comment draft survives reload, a failed send keeps text, and Ctrl+Enter sends", async ({ page }) => {
    const server = stateful(baseDetail());
    let fail = true;
    const originalComment = server.mock.comment;
    server.mock.comment = (req) => {
      if (fail) return { status: 422, body: { error: "The comment is too long.", code: "plan_text_too_long" } };
      return originalComment(req);
    };
    const clean = await open(page, { mock: server.mock });
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds");
    await page.getByRole("textbox", { name: "Comment", exact: true }).fill("Keep this draft");
    await page.getByRole("button", { name: "Comment", exact: true }).click();
    await expect(page.getByRole("alert")).toContainText("The comment is too long.");
    await expect(page.getByRole("textbox", { name: "Comment", exact: true })).toHaveValue("Keep this draft");
    const key = await page.evaluate(() => Object.keys(sessionStorage).find((k) => k.endsWith(":acme:3:comment")) ?? null);
    expect(key).toContain(PERSON.lan.id);
    expect(await page.evaluate((k) => (k ? sessionStorage.getItem(k) : null), key)).toBe("Keep this draft");

    await page.reload();
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds");
    await expect(page.getByRole("textbox", { name: "Comment", exact: true })).toHaveValue("Keep this draft");
    fail = false;
    await page.getByRole("textbox", { name: "Comment", exact: true }).focus();
    await page.keyboard.press("Control+Enter");
    await expect(page.getByRole("textbox", { name: "Comment", exact: true })).toHaveValue("");
    await expect(page.locator('[data-name="Activity"]')).toContainText("Keep this draft");
    await assertNoAxeViolations(page, "issue after comment", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors.filter((msg) => !msg.includes("422"))).toEqual([]);
  });

  test("Close issue, close with a reason, close with comment and Reopen", async ({ page }) => {
    const server = stateful(baseDetail());
    const clean = await open(page, { mock: server.mock });
    const badge = page.locator('[data-name="state"]');
    await expect(badge).toHaveText("Open");
    await page.getByRole("button", { name: "Close issue" }).click();
    await expect(badge).toHaveText("Closed");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    // Open sub-issues are left open.
    // The sub-issue itself and its pull request.
    await expect(page.locator('[data-name="sub EG-9"]').getByRole("img", { name: "Open" })).toHaveCount(2);

    await page.getByRole("button", { name: "Reopen issue" }).click();
    await expect(badge).toHaveText("Open");

    await page.getByRole("button", { name: "Close with a reason" }).click();
    await expect(page.getByRole("menuitem", { name: /Completed/ })).toBeVisible();
    await expect(page.getByRole("menuitem", { name: /Duplicate/ })).toBeVisible();
    await page.getByRole("menuitem", { name: /Not planned/ }).click();
    await expect(badge).toHaveText("Closed as not planned");

    await page.getByRole("button", { name: "Reopen issue" }).click();
    await page.getByLabel("Comment").fill("Closing with EG-9");
    await page.getByRole("button", { name: "Close with comment" }).click();
    await expect(badge).toHaveText("Closed");
    await expect(page.locator('[data-name="Activity"]')).toContainText("Closing with EG-9");

    await assertNoAxeViolations(page, "issue after close", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("Delete issue is in More actions, says sub-issues become top issues and returns to Issues", async ({ page }) => {
    const server = stateful(baseDetail());
    const clean = await open(page, { mock: server.mock });
    await page.getByRole("button", { name: "More actions" }).click();
    await page.getByRole("menuitem", { name: "Delete issue" }).click();
    const dialog = page.getByRole("alertdialog");
    await expect(dialog).toContainText(/sub-issues become top issues/i);
    await dialog.getByRole("button", { name: "Delete" }).click();
    await expect(page).toHaveURL(new RegExp(`/pipelines/${WS}/issues(\\?.*)?$`));
    expect(new URL(page.url()).pathname).toBe(`/pipelines/${WS}/issues`);
    await expect(page.getByRole("heading", { name: "Issues" })).toBeVisible();
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [360, 768, 1280, 1580]) {
      test(`very long word and 100 sub-issues at ${width}px ${theme}`, async ({ page }) => {
        const longWord = "x".repeat(220);
        const children: DbtPlanningIssue[] = Array.from({ length: 100 }, (_, i) =>
          issue({ number: 1000 + i, key: `EG-${1000 + i}`, title: `Sub-issue ${i + 1}` }),
        );
        const detail = baseDetail({
          title: `A title with ${longWord} — Sửa lỗi nhập dữ liệu ngân hàng — إصلاح استيراد البيانات المصرفية`,
          description: `A long word ${longWord} and a link EG-9. Sửa lỗi nhập dữ liệu ngân hàng vào thứ Hai, khi ngân hàng không gửi tệp. إصلاح استيراد البيانات المصرفية في أيام الاثنين.`,
          sub_issues: subIssues(100, 37),
          children,
        });
        const server = stateful(detail);
        server.setTimeline([
          timelineEntry({
            id: "viet-arabic",
            kind: "comment",
            actor: PERSON.lan,
            body_md: "Sửa lỗi nhập dữ liệu ngân hàng vào thứ Hai. إصلاح استيراد البيانات المصرفية في أيام الاثنين.",
            can_edit: false,
            can_delete: false,
          }),
        ]);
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
        const fullHeight = await page.evaluate(() => {
          const main = document.querySelector("main");
          if (!main) return document.documentElement.scrollHeight;
          const chrome = window.innerHeight - main.clientHeight;
          return Math.max(900, main.scrollHeight + chrome);
        });
        await page.setViewportSize({ width, height: fullHeight });
        await expect(page.getByRole("heading", { level: 1 })).toContainText("Book refunds on the day of the order");
        await page.screenshot({ path: `${SHOTS!}/ours-issue-${theme}-${width}.png`, fullPage: true });
      });
    }
  }
});
