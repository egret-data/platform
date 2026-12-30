import { mkdirSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import type { DbtPlanningBoard, DbtPlanningIssue, DbtPlanningMilestone, DbtPlanningStatus } from "../../src/api/generated/model";
import { BOARD, LABELS, MILESTONES, PERSON, ago, issue, milestone } from "../../src/routes/pipelines/planning/__tests__/planData";
import { assertNoAxeViolations } from "./axe";
import { PlanningMock, WS, mockPlanning } from "./planningMock";

/**
 * The Projects board, Milestones and the Labels dialog on the canned planning API
 * (the approved v8 mock): the four lists, moves by menu, mouse and keyboard, the
 * phone menu, the labels dialog, the milestone forms, axe on WCAG 2.2 A/AA, the
 * widths in light and dark, and the screenshots next to the mock.
 *
 * Opt-in: EGRET_E2E_PLANNING_MOCK=1 with Vite on EGRET_E2E_BASE_URL (default :5173).
 * EGRET_E2E_SHOTS=<dir> writes the screenshots (deviceScaleFactor 2, 1280 and 360, light and dark).
 */
const ENABLED = process.env.EGRET_E2E_PLANNING_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

const clone = <T,>(value: T): T => JSON.parse(JSON.stringify(value)) as T;
const withoutNetworkNoise = (errors: string[]) => errors.filter((msg) => !msg.includes("Failed to load resource"));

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
  const { theme = "light", width = 1280, height = 900, mock = new PlanningMock(), entry } = options;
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
  await page.goto(entry ?? `/pipelines/${WS}/board`);
  return { server, external, consoleErrors, pageErrors };
}

const boardPatches = (server: PlanningMock) =>
  server.requests.filter((r) => r.method === "PATCH" && /\/dbt\/plan\/issues\/\d+$/.test(r.path));
const boardGets = (server: PlanningMock) =>
  server.requests.filter((r) => r.method === "GET" && r.path === `/ws/${WS}/dbt/plan/board`);
const columnLocator = (page: Page, label: string) => page.locator(`[data-name="column ${label}"]`);
const cardLocator = (page: Page, key: string) => page.locator(`[data-name="card ${key}"]`);

async function dragCardTo(page: Page, key: string, label: string) {
  const card = cardLocator(page, key);
  await card.scrollIntoViewIfNeeded();
  const box = await card.boundingBox();
  const target = await columnLocator(page, label).boundingBox();
  if (!box || !target) throw new Error("drag boxes missing");
  const startX = box.x + Math.min(24, box.width / 2);
  const startY = box.y + Math.min(18, box.height / 2);
  await page.mouse.move(startX, startY);
  await page.mouse.down();
  await page.mouse.move(startX + 12, startY + 4, { steps: 5 });
  await page.mouse.move(target.x + target.width / 2, target.y + 120, { steps: 12 });
  await page.mouse.up();
}

function isoDate(date: Date): string {
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, "0");
  const d = String(date.getDate()).padStart(2, "0");
  return `${y}-${m}-${d}`;
}
const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

function crowdedBoard(): DbtPlanningBoard {
  const statuses: DbtPlanningStatus[] = ["todo", "in_progress", "in_review", "done"];
  const pieces = [
    "Sửa lỗi nhập dữ liệu ngân hàng vào thứ Hai khi không có tệp gửi đến, và ghi lại cảnh báo cho nhóm vận hành. ",
    "إصلاح استيراد البيانات المصرفية في أيام الاثنين عندما لا يرسل البنك أي ملف، مع إشعار فريق التشغيل. ",
    "A long title that keeps going so a narrow screen wraps it instead of pushing the page sideways. ",
  ];
  const longTitle = (i: number) =>
    `${pieces[i % pieces.length]}${pieces[(i + 1) % pieces.length]}`.repeat(3) + ` Item ${i + 1}`;
  let number = 1;
  const columns = statuses.map((status) => {
    const items: DbtPlanningIssue[] = Array.from({ length: 50 }, (_, i) => {
      const n = number++;
      return issue({
        number: n,
        key: `EG-${n}`,
        title: longTitle(n),
        status,
        state: status === "done" ? "closed" : "open",
        close_reason: status === "done" ? "completed" : null,
        closed_by: status === "done" ? PERSON.lan : null,
        closed_at: status === "done" ? ago(1) : null,
        assignees: [PERSON.lan, PERSON.minh],
        labels: LABELS.slice(0, 6),
        type: i % 3 === 0 ? "bug" : i % 3 === 1 ? "feature" : "task",
        sub_issues: { total: 3, closed: i % 4 },
        created_at: ago(5),
        updated_at: ago(1),
      });
    });
    return { status, total: status === "todo" ? 2000 : 50, items };
  });
  return { name: "Data platform", columns };
}

test.describe("Projects board on the canned planning API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  test("the board matches the mock: its own name, four lists with counts, cards and Add item; it is never called dbt project", async ({
    page,
  }) => {
    const clean = await open(page);
    await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
    await expect(page.getByText(/dbt project/i)).toHaveCount(0);
    for (const [label, count] of [
      ["Todo", "2"],
      ["In progress", "3"],
      ["In review", "1"],
      ["Done", "2"],
    ] as const) {
      const column = columnLocator(page, label);
      await expect(column).toBeVisible();
      await expect(column.getByRole("heading", { name: new RegExp(`^${label}\\s*${count}$`) })).toBeVisible();
      await expect(column.getByRole("textbox", { name: `Add item to ${label}` })).toHaveAttribute("placeholder", "Add item");
    }
    const card = cardLocator(page, "EG-6");
    await expect(card.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toHaveAttribute(
      "href",
      `/pipelines/${WS}/issues/EG-6`,
    );
    await expect(card.getByRole("img", { name: "Open" })).toBeVisible();
    await expect(card.getByText("Bug", { exact: true })).toBeVisible();
    await expect(card.getByText("airflow", { exact: true })).toBeVisible();
    await expect(cardLocator(page, "EG-7").getByRole("img", { name: "Closed" })).toBeVisible();
    await expect(card.getByRole("img", { name: "ha" })).toBeVisible();
    await assertNoAxeViolations(page, "projects board", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("rename in place and reset to the workspace's name", async ({ page }) => {
    const clean = await open(page);
    await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
    await page.getByRole("button", { name: "Rename board" }).click();
    const input = page.getByRole("textbox", { name: "Board name" });
    await expect(input).toHaveValue("Data platform");
    await input.fill("Roadmap");
    await input.press("Enter");
    await expect(page.getByRole("heading", { level: 1, name: "Roadmap" })).toBeVisible();
    expect((clean.server.requests.find((r) => r.method === "PATCH" && r.path.endsWith("/board"))?.body as { name: string }).name).toBe(
      "Roadmap",
    );
    await page.getByRole("button", { name: "Rename board" }).click();
    const again = page.getByRole("textbox", { name: "Board name" });
    await again.fill("");
    await again.press("Enter");
    await expect(page.getByRole("heading", { level: 1, name: "Acme" })).toBeVisible();
    expect(
      (clean.server.requests.filter((r) => r.method === "PATCH" && r.path.endsWith("/board")).at(-1)?.body as { name: null })
        .name,
    ).toBeNull();
    await expect(page.getByText(/dbt project/i)).toHaveCount(0);
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("filter with the same search box and parser; a bad search keeps the board", async ({ page }) => {
    const mock = new PlanningMock();
    mock.answer = (req) => {
      if (req.method === "GET" && req.path === `/ws/${WS}/dbt/plan/board` && req.query.get("q") === "is:banana") {
        return {
          status: 400,
          body: {
            error: "Unknown search term",
            code: "plan_search_invalid",
            details: { term: "is:banana" },
          },
        };
      }
      return undefined;
    };
    const clean = await open(page, { mock });
    await expect(cardLocator(page, "EG-6")).toBeVisible();
    const box = page.getByRole("textbox", { name: "Search" });
    await box.fill("is:banana");
    await box.press("Enter");
    await expect(page.getByRole("alert")).toContainText('"is:banana" is not a valid search filter');
    await expect(cardLocator(page, "EG-6")).toBeVisible();
    await box.fill("label:airflow");
    await box.press("Enter");
    await expect
      .poll(() => boardGets(clean.server).at(-1)?.query.get("q"))
      .toBe("label:airflow");
    await expect(cardLocator(page, "EG-6")).toBeVisible();
    await assertNoAxeViolations(page, "board with a bad search", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(withoutNetworkNoise(clean.consoleErrors)).toEqual([]);
  });

  test("move by menu: at once, focus stays, live region says it moved; Done closes and out reopens", async ({ page }) => {
    const clean = await open(page);
    await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
    await page.getByRole("button", { name: "Move EG-4" }).click();
    await page.getByRole("menuitem", { name: "In review" }).click();
    await expect(columnLocator(page, "In review").getByText("Load exchange rates every day")).toBeVisible();
    await expect(columnLocator(page, "Todo").getByText("Load exchange rates every day")).toHaveCount(0);
    await expect(page.getByText("EG-4 moved to In review")).toHaveCount(1);
    await expect.poll(() => cardLocator(page, "EG-4").evaluate((el) => el.contains(document.activeElement))).toBe(true);
    await expect.poll(() => boardPatches(clean.server).at(-1)?.body).toEqual({ status: "in_review" });

    await page.getByRole("button", { name: "Move EG-4" }).click();
    await page.getByRole("menuitem", { name: "Done" }).click();
    await expect(columnLocator(page, "Done").getByText("Load exchange rates every day")).toBeVisible();
    await expect(cardLocator(page, "EG-4").getByRole("img", { name: "Closed" })).toBeVisible();
    await expect.poll(() => boardPatches(clean.server).at(-1)?.body).toEqual({
      status: "done",
      close_reason: "completed",
    });
    await expect(cardLocator(page, "EG-4").getByRole("img", { name: "Open" })).toHaveCount(0);

    await page.getByRole("button", { name: "Move EG-4" }).click();
    await page.getByRole("menuitem", { name: "Todo" }).click();
    await expect(columnLocator(page, "Todo").getByText("Load exchange rates every day")).toBeVisible();
    await expect(cardLocator(page, "EG-4").getByRole("img", { name: "Open" })).toBeVisible();
    await expect.poll(() => boardPatches(clean.server).at(-1)?.body).toEqual({ status: "todo" });
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("on a phone the card's menu moves it", async ({ page }) => {
    const clean = await open(page, { width: 360, height: 800 });
    await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
    const todo = columnLocator(page, "Todo");
    const box = await todo.boundingBox();
    const scroller = await page.locator('[data-name="column Todo"]').locator("xpath=..").boundingBox();
    expect(box && scroller && box.width >= scroller.width - 4).toBe(true);
    await cardLocator(page, "EG-4").getByRole("button", { name: "Move EG-4" }).click();
    await page.getByRole("menuitem", { name: "In progress" }).click();
    await expect(columnLocator(page, "In progress").getByText("Load exchange rates every day")).toBeVisible();
    await expect.poll(() => boardPatches(clean.server).at(-1)?.body).toEqual({ status: "in_progress" });
    const sideways = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
    expect(sideways).toBe(false);
    await assertNoAxeViolations(page, "board at 360px", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("the card's menu shows on hover and on focus, and is hidden otherwise", async ({ page }) => {
    await open(page);
    const card = cardLocator(page, "EG-4");
    const wrap = card.getByRole("button", { name: "Move EG-4" }).locator("xpath=..");
    const opacity = () => wrap.evaluate((el) => getComputedStyle(el).opacity);
    await expect.poll(opacity).toBe("0");
    await card.hover();
    await expect.poll(opacity).toBe("1");
    await page.mouse.move(0, 0);
    await expect.poll(opacity).toBe("0");
    await card.focus();
    await expect.poll(opacity).toBe("1");
  });

  test("on a touch screen the card's menu is always shown", async ({ browser }) => {
    const context = await browser.newContext({ baseURL: BASE, hasTouch: true, viewport: { width: 360, height: 800 } });
    const page = await context.newPage();
    try {
      await open(page, { width: 360, height: 800 });
      const wrap = cardLocator(page, "EG-4").getByRole("button", { name: "Move EG-4" }).locator("xpath=..");
      await expect.poll(() => wrap.evaluate((el) => getComputedStyle(el).opacity)).toBe("1");
    } finally {
      await context.close();
    }
  });

  test("drag with a real mouse moves the card and announces it", async ({ page }) => {
    const clean = await open(page);
    await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
    await dragCardTo(page, "EG-4", "In review");
    await expect(columnLocator(page, "In review").getByText("Load exchange rates every day")).toBeVisible();
    await expect(page.getByText("EG-4 moved to In review")).toHaveCount(1);
    await expect.poll(() => boardPatches(clean.server).at(-1)?.body).toEqual({ status: "in_review" });
    await expect.poll(() => cardLocator(page, "EG-4").evaluate((el) => el.contains(document.activeElement))).toBe(true);
    await assertNoAxeViolations(page, "board after a mouse drag", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("keyboard drag with announcements; Escape and its own column send nothing", async ({ page }) => {
    const clean = await open(page);
    await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
    const dragCard = cardLocator(page, "EG-10");
    await dragCard.focus();
    await page.keyboard.press("Space");
    await page.waitForTimeout(150);
    await page.keyboard.press("ArrowRight");
    await expect(page.getByText("EG-10 is over In progress.")).toHaveCount(1);
    await page.keyboard.press("ArrowRight");
    await expect(page.getByText("EG-10 is over In review.")).toHaveCount(1);
    await page.keyboard.press("Space");
    await expect(columnLocator(page, "In review").getByText("Rebuild the last 90 days once")).toBeVisible();
    await expect(page.getByText("EG-10 moved to In review")).toHaveCount(1);
    await expect.poll(() => boardPatches(clean.server).at(-1)?.body).toEqual({ status: "in_review" });
    await expect.poll(() => cardLocator(page, "EG-10").evaluate((el) => el.contains(document.activeElement))).toBe(true);
    const moves = boardPatches(clean.server).length;

    const escape = cardLocator(page, "EG-4");
    await escape.focus();
    await page.keyboard.press("Space");
    await page.waitForTimeout(150);
    await page.keyboard.press("ArrowRight");
    await expect(page.getByText("EG-4 is over In progress.")).toHaveCount(1);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(250);
    await expect(columnLocator(page, "Todo").getByText("Load exchange rates every day")).toBeVisible();
    expect(boardPatches(clean.server).length).toBe(moves);

    await escape.focus();
    await page.keyboard.press("Space");
    await page.waitForTimeout(150);
    await page.keyboard.press("Space");
    await page.waitForTimeout(250);
    await expect(columnLocator(page, "Todo").getByText("Load exchange rates every day")).toBeVisible();
    expect(boardPatches(clean.server).length).toBe(moves);
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("a refused move puts the card back, keeps focus and says why", async ({ page }) => {
    const mock = new PlanningMock();
    mock.answer = (req) =>
      req.method === "PATCH" && req.path.endsWith("/issues/4")
        ? { status: 503, body: { error: "The board is offline. Try again.", code: "unavailable" } }
        : undefined;
    const clean = await open(page, { mock });
    await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
    await page.getByRole("button", { name: "Move EG-4" }).click();
    await page.getByRole("menuitem", { name: "In review" }).click();
    await expect(page.getByRole("alert")).toContainText("The board is offline. Try again.");
    await expect(columnLocator(page, "Todo").getByText("Load exchange rates every day")).toBeVisible();
    await expect(columnLocator(page, "In review").getByText("Load exchange rates every day")).toHaveCount(0);
    await expect.poll(() => cardLocator(page, "EG-4").evaluate((el) => el.contains(document.activeElement))).toBe(true);
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(withoutNetworkNoise(clean.consoleErrors)).toEqual([]);
  });

  test("read only, no permission, 501 and 503 as on the list", async ({ page }) => {
    const readOnly = new PlanningMock();
    readOnly.permissions = ["dbt:read", "dbt:plan:read"];
    const first = await open(page, { mock: readOnly });
    await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
    await expect(cardLocator(page, "EG-4")).toBeVisible();
    await expect(page.getByRole("button", { name: /^Drag / })).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^Move / })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Rename board" })).toHaveCount(0);
    await expect(page.getByRole("textbox", { name: /^Add item to / })).toHaveCount(0);
    await assertNoAxeViolations(page, "read-only board", "[data-page-width]");
    expect(first.server.requests.filter((r) => r.method !== "GET")).toHaveLength(0);
    await page.unrouteAll({ behavior: "wait" });

    const noPermission = new PlanningMock();
    noPermission.permissions = ["dbt:read"];
    await mockPlanning(page, noPermission);
    await page.goto(`/pipelines/${WS}/board`);
    await expect(
      page.getByText("You need the dbt:plan:read permission to read issues in this workspace."),
    ).toBeVisible();
    await assertNoAxeViolations(page, "board without permission", "[data-page-width]");
    expect(boardGets(noPermission)).toHaveLength(0);
    await page.unrouteAll({ behavior: "wait" });

    const unavailable = new PlanningMock();
    unavailable.answer = (req) =>
      req.method === "GET" && req.path.endsWith("/board")
        ? { status: 501, body: { error: "not implemented", code: "not_implemented" } }
        : undefined;
    await mockPlanning(page, unavailable);
    await page.goto(`/pipelines/${WS}/board`);
    await expect(page.getByRole("heading", { name: "Projects aren't available yet" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Open Pipelines" })).toHaveAttribute("href", `/pipelines/${WS}`);
    await assertNoAxeViolations(page, "board 501", "[data-page-width]");
    await page.unrouteAll({ behavior: "wait" });

    let fail = true;
    const restarting = new PlanningMock();
    restarting.answer = (req) =>
      req.method === "GET" && req.path.endsWith("/board") && fail
        ? { status: 503, body: { error: "The board is restarting.", code: "unavailable" } }
        : undefined;
    await mockPlanning(page, restarting);
    await page.goto(`/pipelines/${WS}/board`);
    await expect(page.getByRole("alert")).toContainText("The board is restarting.");
    fail = false;
    await page.getByRole("button", { name: "Retry" }).click();
    await expect(cardLocator(page, "EG-4")).toBeVisible();
    await assertNoAxeViolations(page, "board recovered from 503", "[data-page-width]");
    expect(restarting.requests.some((r) => r.method === "GET")).toBe(true);
  });

  test("shows the server's message on a failed 503 without losing the board name", async ({ page }) => {
    const mock = new PlanningMock();
    mock.answer = (req) =>
      req.method === "GET" && req.path.endsWith("/board")
        ? { status: 503, body: { error: "The board is restarting.", code: "unavailable" } }
        : undefined;
    const clean = await open(page, { mock });
    await expect(page.getByRole("alert")).toContainText("The board is restarting.");
    await expect(page.getByRole("button", { name: "Retry" })).toBeVisible();
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(withoutNetworkNoise(clean.consoleErrors)).toEqual([]);
  });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [360, 768, 1280, 1580] as const) {
      test(`4 columns of 50 cards with 100 KB of long Vietnamese and Arabic titles at ${width}px ${theme}`, async ({
        page,
      }) => {
        const mock = new PlanningMock();
        mock.board = crowdedBoard();
        const clean = await open(page, { theme, width, mock });
        await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
        const cards = page.locator('[data-name^="card "]');
        await expect(cards).toHaveCount(200);
        await expect(columnLocator(page, "Todo")).toContainText("Sửa lỗi nhập dữ liệu");
        await expect(columnLocator(page, "Todo")).toContainText("إصلاح استيراد البيانات");
        await expect(columnLocator(page, "Todo").getByRole("link", { name: "Show all 2000" })).toBeVisible();
        const sideways = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
        expect(sideways, `the page scrolls sideways at ${width}px ${theme}`).toBe(false);
        if (width === 360) {
          const todoBox = await columnLocator(page, "In progress").boundingBox();
          const scroller = await columnLocator(page, "In progress").locator("xpath=..").boundingBox();
          expect(todoBox && scroller && todoBox.width >= scroller.width - 4).toBe(true);
        }
        await assertNoAxeViolations(page, `crowded board ${theme} ${width}`, "[data-page-width]");
        expect(clean.external).toEqual([]);
        expect(clean.pageErrors).toEqual([]);
        expect(clean.consoleErrors).toEqual([]);
      });
    }
  }
});

test.describe("Milestones and the Labels dialog on the canned planning API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  test("milestones match the mock: open and closed with counts, due dates in words, progress and search links", async ({
    page,
  }) => {
    const now = new Date();
    const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
    const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    const mock = new PlanningMock();
    mock.milestones = [
      milestone({
        id: "m-today",
        title: "Ship v2",
        description: "Ready for launch",
        due_date: isoDate(today),
        open_issues: 4,
        closed_issues: 1,
      }),
      milestone({
        id: "m-past",
        title: "Old one",
        due_date: isoDate(yesterday),
        open_issues: 0,
        closed_issues: 3,
      }),
      milestone({
        id: "m-closed",
        title: "Closed one",
        closed: true,
        open_issues: 0,
        closed_issues: 2,
      }),
    ];
    const clean = await open(page, { mock, entry: `/pipelines/${WS}/milestones` });
    await expect(page.getByRole("heading", { level: 1, name: "Milestones" })).toBeVisible();
    await expect(page.getByRole("button", { name: /^Open\s+2$/ })).toBeVisible();
    await expect(page.getByRole("button", { name: /^Closed\s+1$/ })).toBeVisible();
    const todayRow = page.locator('[data-name="milestone Ship v2"]');
    await expect(todayRow.getByRole("link", { name: "Ship v2" })).toHaveAttribute(
      "href",
      `/pipelines/${WS}/issues?q=${encodeURIComponent('is:open milestone:"Ship v2"')}`,
    );
    await expect(todayRow).toContainText(
      `Due by ${MONTHS[today.getMonth()]} ${today.getDate()}`,
    );
    await expect(todayRow).toContainText("20% complete · 4 open · 1 closed");
    await expect(todayRow.getByRole("progressbar", { name: "Ship v2 progress" })).toHaveAttribute("aria-valuenow", "20");
    const pastRow = page.locator('[data-name="milestone Old one"]');
    await expect(pastRow).toContainText("Past due by 1 day");
    await expect(page.locator('[data-name="milestone Closed one"]')).toHaveCount(0);
    await page.getByRole("button", { name: /^Closed\s+1$/ }).click();
    await expect(page.locator('[data-name="milestone Closed one"]')).toBeVisible();
    await expect(page.locator('[data-name="milestone Ship v2"]')).toHaveCount(0);
    await assertNoAxeViolations(page, "milestones closed", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("new, edit, close and delete with the number of issues that lose the milestone; bad names refused", async ({
    page,
  }) => {
    const mock = new PlanningMock();
    mock.milestones = [
      milestone({ id: "m-2027-01", title: "Ship v2", open_issues: 3, closed_issues: 2 }),
      milestone({ id: "m-2027-02", title: "Other", open_issues: 1, closed_issues: 0 }),
    ];
    const clean = await open(page, { mock, entry: `/pipelines/${WS}/milestones` });
    await expect(page.getByRole("heading", { level: 1, name: "Milestones" })).toBeVisible();

    await page.getByRole("button", { name: "New milestone" }).click();
    const create = page.getByRole("dialog", { name: "New milestone" });
    await create.getByLabel("Title").fill("Ship, v3");
    await create.getByRole("button", { name: "Create" }).click();
    await expect(create.getByRole("alert")).toContainText("A milestone title cannot contain a comma or a double quote.");
    expect(mock.requests.filter((r) => r.method === "POST" && r.path.endsWith("/milestones"))).toHaveLength(0);
    await create.getByLabel("Title").fill('Ship "v3"');
    await create.getByRole("button", { name: "Create" }).click();
    await expect(create.getByRole("alert")).toContainText("A milestone title cannot contain a comma or a double quote.");
    expect(mock.requests.filter((r) => r.method === "POST" && r.path.endsWith("/milestones"))).toHaveLength(0);

    await create.getByLabel("Title").fill("Ship v3");
    await create.getByLabel("Description").fill("Ready for launch");
    await create.getByLabel("Due date").fill("2027-03-01");
    await create.getByRole("button", { name: "Create" }).click();
    await expect(page.locator('[data-name="milestone Ship v3"]')).toBeVisible();
    await expect(create).toHaveCount(0);
    const post = mock.requests.find((r) => r.method === "POST" && r.path.endsWith("/milestones"));
    expect(post?.body).toEqual({ title: "Ship v3", description: "Ready for launch", due_date: "2027-03-01" });

    await page.getByRole("button", { name: "More actions for Ship v3" }).click();
    await page.getByRole("menuitem", { name: "Edit" }).click();
    const edit = page.getByRole("dialog", { name: "Edit milestone" });
    await expect(edit.getByLabel("Title")).toHaveValue("Ship v3");
    await expect(edit.getByLabel("Due date")).toHaveValue("2027-03-01");
    await edit.getByLabel("Title").fill("Ship v3.1");
    await edit.getByLabel("Due date").fill("");
    await edit.getByRole("button", { name: "Save" }).click();
    await expect(page.locator('[data-name="milestone Ship v3.1"]')).toBeVisible();
    expect(
      mock.requests.find((r) => r.method === "PATCH" && r.path.includes("/milestones/"))?.body,
    ).toEqual({ title: "Ship v3.1", description: "Ready for launch", due_date: null });

    await page.getByRole("button", { name: "More actions for Ship v3.1" }).click();
    await page.getByRole("menuitem", { name: "Close" }).click();
    await expect(page.locator('[data-name="milestone Ship v3.1"]')).toHaveCount(0);
    expect((mock.requests.filter((r) => r.method === "PATCH" && r.path.includes("/milestones/")).at(-1)?.body as { closed: boolean }).closed).toBe(true);

    await page.getByRole("button", { name: "More actions for Ship v2" }).click();
    await page.getByRole("menuitem", { name: "Delete" }).click();
    const confirm = page.getByRole("alertdialog");
    await expect(confirm).toContainText("Delete Ship v2?");
    await expect(confirm).toContainText("5 issues will lose this milestone.");
    await confirm.getByRole("button", { name: "Delete" }).click();
    await expect(page.locator('[data-name="milestone Ship v2"]')).toHaveCount(0);
    expect(mock.requests.some((r) => r.method === "DELETE" && r.path.endsWith("/milestones/m-2027-01"))).toBe(true);
    await assertNoAxeViolations(page, "milestones after actions", "[data-page-width]");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  test("read only, no permission, 501 and 503 for milestones", async ({ page }) => {
    const readOnly = new PlanningMock();
    readOnly.permissions = ["dbt:read", "dbt:plan:read"];
    await open(page, { mock: readOnly, entry: `/pipelines/${WS}/milestones` });
    await expect(page.getByRole("heading", { level: 1, name: "Milestones" })).toBeVisible();
    await expect(page.getByRole("link", { name: "2027-01" })).toBeVisible();
    await expect(page.getByRole("button", { name: "New milestone" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^More actions for / })).toHaveCount(0);
    await assertNoAxeViolations(page, "read-only milestones", "[data-page-width]");
    expect(readOnly.requests.filter((r) => r.method !== "GET")).toHaveLength(0);
    await page.unrouteAll({ behavior: "wait" });

    const noPermission = new PlanningMock();
    noPermission.permissions = ["dbt:read"];
    await mockPlanning(page, noPermission);
    await page.goto(`/pipelines/${WS}/milestones`);
    await expect(
      page.getByText("You need the dbt:plan:read permission to read issues in this workspace."),
    ).toBeVisible();
    await page.unrouteAll({ behavior: "wait" });

    const unavailable = new PlanningMock();
    unavailable.answer = (req) =>
      req.method === "GET" && req.path.endsWith("/milestones")
        ? { status: 501, body: { error: "not implemented", code: "not_implemented" } }
        : undefined;
    await mockPlanning(page, unavailable);
    await page.goto(`/pipelines/${WS}/milestones`);
    await expect(page.getByRole("heading", { name: "Milestones aren't available yet" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Open Pipelines" })).toHaveAttribute("href", `/pipelines/${WS}`);
    await page.unrouteAll({ behavior: "wait" });

    let fail = true;
    const restarting = new PlanningMock();
    restarting.answer = (req) =>
      req.method === "GET" && req.path.endsWith("/milestones") && fail
        ? { status: 503, body: { error: "The milestones are restarting.", code: "unavailable" } }
        : undefined;
    await mockPlanning(page, restarting);
    await page.goto(`/pipelines/${WS}/milestones`);
    await expect(page.getByRole("alert")).toContainText("The milestones are restarting.");
    fail = false;
    await page.getByRole("button", { name: "Retry" }).click();
    await expect(page.getByRole("link", { name: "2027-01" })).toBeVisible();
  });

  test("the Labels dialog opens from the picker: rename, eight colours and delete", async ({ page }) => {
    const clean = await open(page, { entry: `/pipelines/${WS}/issues` });
    await expect(page.getByRole("link", { name: "Nightly import from the bank fails on Mondays" })).toBeVisible();
    await page.getByRole("button", { name: "Labels" }).click();
    await page.getByRole("menuitem", { name: "Edit labels" }).click();
    const dialog = page.getByRole("dialog", { name: "Labels" });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByText("airflow")).toBeVisible();
    await dialog.getByRole("button", { name: "Colour of airflow" }).click();
    await expect(page.getByRole("menuitemradio")).toHaveCount(8);
    await page.getByRole("menuitemradio", { name: "Blue" }).click();
    await expect.poll(() => clean.server.requests.find((r) => r.method === "PATCH" && r.path.endsWith("/labels/label-airflow"))?.body).toEqual({ color: "blue" });
    await expect(dialog.getByText("airflow")).toHaveClass(/bg-label-blue/);
    await dialog.getByRole("button", { name: "Rename airflow" }).click();
    const nameInput = dialog.getByRole("textbox", { name: "Label name" });
    await nameInput.fill("data");
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(dialog.getByText("data")).toBeVisible();
    await dialog.getByRole("button", { name: "Delete data" }).click();
    const confirm = page.getByRole("alertdialog");
    await expect(confirm).toContainText("Delete data?");
    await confirm.getByRole("button", { name: "Delete" }).click();
    await expect(dialog.getByText("data")).toHaveCount(0);
    await assertNoAxeViolations(page, "labels dialog", "[role='dialog']");
    expect(clean.external).toEqual([]);
    expect(clean.pageErrors).toEqual([]);
    expect(clean.consoleErrors).toEqual([]);
  });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [360, 1280] as const) {
      test(`milestones for long names at ${width}px ${theme}: no page sideways, axe`, async ({ page }) => {
        const mock = new PlanningMock();
        mock.milestones = [
          milestone({
            id: "m-long",
            title: "Bản phát hành mùa xuân cho nhóm dữ liệu và vận hành",
            description: "Mô tả dài bằng tiếng Việt và العربية للتحقق من الالتفاف داخل العمود.",
            due_date: "2027-06-30",
            open_issues: 12,
            closed_issues: 8,
          }),
        ];
        const clean = await open(page, { mock, width, theme, entry: `/pipelines/${WS}/milestones` });
        await expect(page.getByRole("heading", { level: 1, name: "Milestones" })).toBeVisible();
        await expect(page.locator('[data-name="milestone Bản phát hành mùa xuân cho nhóm dữ liệu và vận hành"]')).toBeVisible();
        const sideways = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
        expect(sideways).toBe(false);
        await assertNoAxeViolations(page, `milestones ${theme} ${width}`, "[data-page-width]");
        expect(clean.external).toEqual([]);
        expect(clean.pageErrors).toEqual([]);
        expect(clean.consoleErrors).toEqual([]);
      });
    }
  }
});

test.describe("Projects and Milestones screenshots (deviceScaleFactor 2)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_PLANNING_MOCK=1 (mock API, Vite dev server)");
  test.skip(!SHOTS, "set EGRET_E2E_SHOTS to write the screenshots");
  test.use({ deviceScaleFactor: 2 });
  test.setTimeout(120_000);

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 360]) {
      test(`projects ${theme} ${width}`, async ({ page }) => {
        mkdirSync(SHOTS!, { recursive: true });
        await open(page, { theme, width, height: 900 });
        await expect(page.getByRole("heading", { level: 1, name: "Data platform" })).toBeVisible();
        await expect(cardLocator(page, "EG-6")).toBeVisible();
        await assertNoAxeViolations(page, `screenshot projects ${theme} ${width}`, "[data-page-width]");
        await page.screenshot({ path: `${SHOTS!}/ours-projects-${theme}-${width}.png` });
      });

      test(`milestones ${theme} ${width}`, async ({ page }) => {
        mkdirSync(SHOTS!, { recursive: true });
        const mock = new PlanningMock();
        mock.milestones = clone(MILESTONES);
        await open(page, { theme, width, height: 900, mock, entry: `/pipelines/${WS}/milestones` });
        await expect(page.getByRole("heading", { level: 1, name: "Milestones" })).toBeVisible();
        await expect(page.getByRole("link", { name: "2027-01" })).toBeVisible();
        await assertNoAxeViolations(page, `screenshot milestones ${theme} ${width}`, "[data-page-width]");
        await page.screenshot({ path: `${SHOTS!}/ours-milestones-${theme}-${width}.png` });
      });
    }
  }
});
