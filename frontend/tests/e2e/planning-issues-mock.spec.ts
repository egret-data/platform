import { mkdirSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import {
  OPEN_ISSUES,
  ago,
  issue,
  issueDetail,
  issuePage,
} from "../../src/routes/pipelines/planning/__tests__/planData";
import { assertNoAxeViolations } from "./axe";
import { PlanningMock, WS, crowdedPage, mockPlanning } from "./planningMock";

/**
 * The issue list on the canned planning API (the 23 endpoints answer 501 today):
 * the mock of the approved v8 screen, its states, axe on WCAG 2.2 A/AA, the four
 * widths in light and dark, and the screenshots next to the mock.
 *
 * Opt-in: EGRET_E2E_PLANNING_MOCK=1 with Vite on EGRET_E2E_BASE_URL (default :5173).
 * EGRET_E2E_SHOTS=<dir> writes the screenshots (deviceScaleFactor 2, 1280 and 360, light and dark).
 */
const ENABLED = process.env.EGRET_E2E_PLANNING_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

interface Clean {
  server: PlanningMock;
  external: string[];
  consoleErrors: string[];
  pageErrors: string[];
}

async function open(
  page: Page,
  options: { theme?: "light" | "dark"; width?: number; height?: number; mock?: PlanningMock; entry?: string } = {},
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
  const server = await mockPlanning(page, mock);
  await page.goto(entry ?? `/pipelines/${WS}/issues`);
  return { server, external, consoleErrors, pageErrors };
}

const qParam = (page: Page): string | null => new URL(page.url()).searchParams.get("q");
const searchBox = (page: Page) => page.getByRole("textbox", { name: "Search" });

test.describe("Issues list on the canned planning API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  test("the list matches the mock: rows, counts, ring, labels, linked pull request and comment", async ({ page }) => {
    const clean = await open(page);
    await expect(page.getByRole("heading", { level: 1, name: "Issues" })).toBeVisible();
    await expect(searchBox(page)).toHaveValue("is:open");
    await expect.poll(() => qParam(page)).toBe("is:open");
    await expect(page.getByRole("button", { name: /^Open\s+6$/ })).toBeVisible();
    await expect(page.getByRole("button", { name: /^Closed\s+2$/ })).toBeVisible();
    await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toHaveAttribute(
      "href",
      `/pipelines/${WS}/issues/EG-6`,
    );
    await expect(page.getByRole("link", { name: "Book refunds on the day of the order" })).toBeVisible();
    await expect(page.locator('[data-name="issue EG-7"]')).toHaveCount(0);
    const one = page.locator('[data-name="issue EG-1"]');
    await expect(one.getByTitle("Sub-issues")).toHaveText("1 / 3");
    await expect(one.getByText("Bug")).toHaveCount(0);
    const six = page.locator('[data-name="issue EG-6"]');
    await expect(six.getByText("Bug", { exact: true })).toBeVisible();
    await expect(six.getByRole("button", { name: "Filter by label airflow" })).toBeVisible();
    await expect(six.getByText("EG-6 · minh opened a day ago · 2027-01")).toBeVisible();
    const nine = page.locator('[data-name="issue EG-9"]');
    await expect(nine.getByTitle("Linked pull requests")).toHaveAttribute("href", `/pipelines/${WS}/changes/p1/50`);
    const three = page.locator('[data-name="issue EG-3"]');
    await expect(three.getByTitle("Comments")).toBeVisible();
    await expect(three.getByRole("img", { name: "lan" })).toBeVisible();
    await expect(three.getByRole("img", { name: "minh" })).toBeVisible();

    await assertNoAxeViolations(page, "issues list", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("search box, menus, Back, Clear and Assigned to me", async ({ page }) => {
    const mock = new PlanningMock();
    mock.issues = (req) =>
      req.query.get("q") === "is:banana"
        ? {
            status: 400,
            body: { error: "Unknown search term", code: "plan_search_invalid", details: { term: "is:banana" } },
          }
        : { body: issuePage(OPEN_ISSUES, 6, 2) };
    const clean = await open(page, { mock });
    await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeVisible();

    await page.getByRole("button", { name: "Labels" }).click();
    await page.getByRole("menuitemcheckbox", { name: "airflow" }).click();
    await expect.poll(() => qParam(page)).toBe("is:open label:airflow");
    await expect(searchBox(page)).toHaveValue("is:open label:airflow");

    await page.getByRole("button", { name: "Types" }).click();
    await page.getByRole("menuitemcheckbox", { name: "Bug" }).click();
    await expect.poll(() => qParam(page)).toBe("is:open label:airflow type:bug");
    await page.getByRole("button", { name: "Types" }).click();
    await page.getByRole("menuitemcheckbox", { name: "Feature" }).click();
    await expect.poll(() => qParam(page)).toBe("is:open label:airflow type:feature");

    await page.getByRole("button", { name: "Author" }).click();
    await page.getByRole("menuitemcheckbox", { name: "minh" }).click();
    await expect.poll(() => qParam(page)).toBe("is:open label:airflow type:feature author:minh");
    await page.getByRole("button", { name: "Assignees" }).click();
    await page.getByRole("menuitemcheckbox", { name: "ha" }).click();
    await expect.poll(() => qParam(page)).toBe("is:open label:airflow type:feature author:minh assignee:ha");
    await page.getByRole("button", { name: "Milestones" }).click();
    await page.getByRole("menuitemcheckbox", { name: "2027-01" }).click();
    const withMilestone = "is:open label:airflow type:feature author:minh assignee:ha milestone:2027-01";
    await expect.poll(() => qParam(page)).toBe(withMilestone);
    await expect.poll(() => mock.issueRequests().at(-1)?.query.get("q")).toBe(withMilestone);
    await expect(searchBox(page)).toHaveValue(withMilestone);

    await page.goBack();
    await expect.poll(() => qParam(page)).toBe("is:open label:airflow type:feature author:minh assignee:ha");
    await expect(searchBox(page)).toHaveValue("is:open label:airflow type:feature author:minh assignee:ha");

    const assigned = page.getByRole("button", { name: "Assigned to me" });
    await expect(assigned).toHaveAttribute("aria-pressed", "false");
    await assigned.click();
    await expect(assigned).toHaveAttribute("aria-pressed", "true");
    await expect.poll(() => qParam(page)).toContain("assignee:@me");
    await assigned.click();
    await expect(assigned).toHaveAttribute("aria-pressed", "false");
    await expect.poll(() => qParam(page)).not.toContain("assignee:@me");

    await searchBox(page).fill("is:banana");
    await searchBox(page).press("Enter");
    await expect(page.getByRole("alert")).toContainText("is:banana");
    await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeVisible();
    await expect(searchBox(page)).toHaveValue("is:banana");
    await assertNoAxeViolations(page, "issues with a bad search", "[data-page-width]");

    await page.getByRole("button", { name: "Clear filter" }).click();
    await expect.poll(() => qParam(page)).toBe("");
    await expect(searchBox(page)).toHaveValue("");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(mock.issueRequests().some((r) => r.query.get("q") === "is:open label:airflow")).toBe(true);
  });

  test("New issue: empty title refused, type picked, created and opens the issue", async ({ page }) => {
    const mock = new PlanningMock();
    mock.issue = () => ({
      body: issueDetail({ number: 11, key: "EG-11", title: "A new issue", description: "Details", type: "bug" }),
    });
    const { server } = await open(page, { mock });
    await page.getByRole("button", { name: "New issue" }).click();
    const dialog = page.getByRole("dialog", { name: "Create new issue" });
    await expect(dialog).toBeVisible();
    await assertNoAxeViolations(page, "new issue dialog", "[role='dialog']");
    await dialog.getByRole("button", { name: "Create" }).click();
    await expect(dialog.getByRole("alert")).toContainText("Add a title");
    expect(server.issueRequests().filter((r) => r.method === "POST")).toHaveLength(0);

    await dialog.getByLabel("Add a title").fill("A new issue");
    await dialog.getByLabel("Add a description").fill("Details");
    await dialog.getByRole("combobox", { name: "Type" }).click();
    await page.getByRole("option", { name: "Bug" }).click();
    await dialog.getByLabel("Add a title").press("Enter");
    await expect(page).toHaveURL(new RegExp(`/pipelines/${WS}/issues/EG-11$`));
    await expect(page.getByRole("heading", { level: 1, name: /A new issue.*EG-11/ })).toBeVisible();
    const post = server.issueRequests().find((r) => r.method === "POST");
    expect(post?.body).toMatchObject({ title: "A new issue", description: "Details", type: "bug" });
  });

  test("states: no issues yet, nothing matches and Clear filters", async ({ page }) => {
    const mock = new PlanningMock();
    mock.issues = (req) =>
      req.query.get("q") === "type:bug" ? { body: issuePage([], 6, 2) } : { body: issuePage(OPEN_ISSUES, 6, 2) };
    await open(page, { mock, entry: `/pipelines/${WS}/issues?q=type%3Abug` });
    await expect(page.getByText("No results")).toBeVisible();
    await page.getByRole("button", { name: "Clear filters" }).click();
    await expect.poll(() => qParam(page)).toBe("is:open");
    await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeVisible();
    await assertNoAxeViolations(page, "issues after Clear filters", "[data-page-width]");

    const empty = new PlanningMock();
    empty.issues = () => ({ body: issuePage([], 0, 0) });
    await mockPlanning(page, empty);
    await page.goto(`/pipelines/${WS}/issues`);
    await expect(page.getByText("Plan your first piece of work")).toBeVisible();
    await expect(page.getByRole("button", { name: "New issue" }).first()).toBeVisible();
    await assertNoAxeViolations(page, "first-run empty state", "[data-page-width]");
  });

  test("states: error with Retry keeps the typed text", async ({ page }) => {
    let failed = true;
    const mock = new PlanningMock();
    mock.issues = () => {
      if (failed) return { status: 400, body: { error: "The list is offline.", code: "invalid_input" } };
      return { body: issuePage(OPEN_ISSUES, 6, 2) };
    };
    await open(page, { mock });
    await expect(page.getByRole("alert")).toContainText("The list is offline.");
    await assertNoAxeViolations(page, "error state", "[data-page-width]");
    await searchBox(page).fill("abc");
    failed = false;
    await page.getByRole("button", { name: "Retry" }).click();
    await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeVisible();
    await assertNoAxeViolations(page, "recovered list", "[data-page-width]");
    await expect(searchBox(page)).toHaveValue("abc");
  });

  test("states: 501 says the issues API is not available; no permission says Forbidden; read only has no New issue", async ({
    page,
  }) => {
    const unavailable = new PlanningMock();
    unavailable.issues = () => ({ status: 501, body: { error: "not implemented", code: "not_implemented" } });
    await open(page, { mock: unavailable });
    await expect(page.getByRole("heading", { name: "Issues aren't available yet" })).toBeVisible();
    await expect(page.getByText(/does not have the issues API yet/i)).toBeVisible();
    await expect(page.getByRole("link", { name: "Open Pipelines" })).toHaveAttribute("href", `/pipelines/${WS}`);
    await assertNoAxeViolations(page, "501 state", "[data-page-width]");

    const noPermission = new PlanningMock();
    noPermission.permissions = ["dbt:read"];
    await page.unrouteAll({ behavior: "wait" });
    await mockPlanning(page, noPermission);
    await page.goto(`/pipelines/${WS}/issues`);
    await expect(
      page.getByText("You need the dbt:plan:read permission to read issues in this workspace."),
    ).toBeVisible();
    await assertNoAxeViolations(page, "no permission state", "[data-page-width]");
    expect(noPermission.issueRequests()).toHaveLength(0);

    const readOnly = new PlanningMock();
    readOnly.permissions = ["dbt:read", "dbt:plan:read"];
    await page.unrouteAll({ behavior: "wait" });
    await mockPlanning(page, readOnly);
    await page.goto(`/pipelines/${WS}/issues`);
    await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeVisible();
    await expect(page.getByRole("button", { name: "New issue" })).toHaveCount(0);
    await assertNoAxeViolations(page, "read-only list", "[data-page-width]");
  });

  test("20,000 issues are paged with Show more", async ({ page }) => {
    const first = Array.from({ length: 25 }, (_, i) =>
      issue({ number: i + 1, key: `EG-${i + 1}`, title: `Page one issue ${i + 1}`, created_at: ago(2) }),
    );
    const next = issue({ number: 26, key: "EG-26", title: "Page two issue 26", created_at: ago(2) });
    const mock = new PlanningMock();
    mock.issues = (req) =>
      req.query.get("cursor") === "c2"
        ? { body: issuePage([next], 10000, 10000, null) }
        : { body: issuePage(first, 10000, 10000, "c2") };
    const { server } = await open(page, { mock });
    await expect(page.getByRole("link", { name: "Page one issue 1", exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Show more" }).click();
    await expect(page.getByRole("link", { name: "Page two issue 26", exact: true })).toBeVisible();
    expect(server.issueRequests().at(-1)?.query.get("cursor")).toBe("c2");
    await expect(page.getByRole("button", { name: "Show more" })).toHaveCount(0);
  });

  test("axe fails on a button without a name", async ({ page }) => {
    await open(page);
    await page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" }).waitFor();
    await page.evaluate(() => {
      const button = document.createElement("button");
      button.id = "axe-proof-no-name";
      document.querySelector("[data-page-width]")!.appendChild(button);
    });
    await expect(assertNoAxeViolations(page, "proof", "[data-page-width]")).rejects.toThrow(/button-name/);
    await page.evaluate(() => document.getElementById("axe-proof-no-name")?.remove());
    await assertNoAxeViolations(page, "issues list after removing the proof button", "[data-page-width]");
  });

  test("keyboard: a filter menu opens, chooses with the arrow keys and Enter, and Escape closes it", async ({ page }) => {
    await open(page);
    await page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" }).waitFor();
    const types = page.getByRole("button", { name: "Types" });
    await types.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("menu")).toBeVisible();
    await assertNoAxeViolations(page, "Types menu", "[role='menu']");
    await expect(page.getByRole("menuitemcheckbox", { name: "Bug" })).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitemcheckbox", { name: "Feature" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect.poll(() => qParam(page)).toBe("is:open type:feature");

    await types.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("menu")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu")).toHaveCount(0);
    await expect.poll(() => qParam(page)).toBe("is:open type:feature");
  });

  test("keyboard: c opens New issue and / focuses the search; inside a field neither fires", async ({ page }) => {
    const clean = await open(page);
    await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeVisible();
    await page.keyboard.press("c");
    const dialog = page.getByRole("dialog", { name: "Create new issue" });
    await expect(dialog).toBeVisible();
    await page.keyboard.press("c");
    await expect(page.getByRole("dialog")).toHaveCount(1);
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    await page.keyboard.press("/");
    const search = searchBox(page);
    await expect(search).toBeFocused();
    await page.keyboard.press("c");
    await expect(page.getByRole("dialog", { name: "Create new issue" })).toHaveCount(0);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [360, 768, 1280, 1440, 1580]) {
      test(`long titles, 20 labels and 10 assignees at ${width}px ${theme}`, async ({ page }) => {
        const crowded = crowdedPage();
        const mock = new PlanningMock();
        mock.labels = crowded.labels;
        mock.people = crowded.people;
        mock.issues = () => ({ body: crowded.issues });
        const clean = await open(page, { theme, width, mock });
        await expect(page.getByRole("link", { name: /Sửa lỗi nhập dữ liệu/ })).toBeVisible();
        await expect(page.getByRole("link", { name: /إصلاح استيراد البيانات/ })).toBeVisible();
        const sideways = await page.evaluate(
          () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
        );
        expect(sideways, `the page scrolls sideways at ${width}px`).toBe(false);
        await assertNoAxeViolations(page, `crowded issues ${theme} ${width}`, "[data-page-width]");
        expect(clean.external).toEqual([]);
        expect(clean.pageErrors).toEqual([]);
        expect(clean.consoleErrors).toEqual([]);
      });
    }
  }
});

test.describe("Issues list screenshots (deviceScaleFactor 2)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.skip(!SHOTS, "set EGRET_E2E_SHOTS to write the screenshots");
  test.use({ deviceScaleFactor: 2 });
  test.setTimeout(120_000);

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 360]) {
      test(`issues ${theme} ${width}`, async ({ page }) => {
        mkdirSync(SHOTS!, { recursive: true });
        await open(page, { theme, width, height: 900 });
        await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeVisible();
        await assertNoAxeViolations(page, `screenshot issues ${theme} ${width}`, "[data-page-width]");
        await page.screenshot({ path: `${SHOTS!}/ours-issues-${theme}-${width}.png` });
      });
    }
  }
});
