/** The form of a scheduled dbt job (A6 10a) on the fake of the jobs API. */
import { expect, test, type Page } from "@playwright/test";
import { assertNoAxeViolations } from "./axe";
import { noHScroll } from "./dbtMock";
import { FakeJobsServer, PROJECT, WS } from "../../src/routes/pipelines/jobs/__tests__/fakeJobs";

async function open(page: Page, theme: "light" | "dark", width: number, server = new FakeJobsServer()) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const raw = req.postData();
    const r = server.handle(req.method(), url.pathname + url.search, raw ? JSON.parse(raw) : undefined);
    await route.fulfill({ status: r.status, contentType: "application/json", body: JSON.stringify(r.body ?? {}) });
  });
  await page.clock.install({ time: new Date("2027-01-02T08:00:00Z") });
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/pipelines/${WS}/jobs/new?project=${PROJECT}`);
  await expect(page.getByRole("textbox", { name: "Name" })).toBeVisible();
  return server;
}

const create = (page: Page) => page.getByRole("button", { name: "Create pull request" });

async function fill(page: Page, build = "dim_products+") {
  await page.getByRole("textbox", { name: "Name" }).fill("weekly_products");
  await page.getByRole("textbox", { name: "What to build" }).fill(build);
  await expect(page.locator('[aria-label="The DAG file"]')).toContainText("DbtDag(");
}

for (const theme of ["light", "dark"] as const) {
  for (const width of [1440, 390]) {
    test(`${theme} ${width}px: empty, issues and filled form pass axe without sideways scroll`, async ({ page }) => {
      await open(page, theme, width);
      await assertNoAxeViolations(page, "empty", "main");
      await create(page).click();
      await expect(page.getByText("enter a name")).toBeVisible();
      await expect(page.getByRole("textbox", { name: "Name" })).toBeFocused();
      await assertNoAxeViolations(page, "issues", "main");
      await fill(page);
      await assertNoAxeViolations(page, "filled", "main");
      expect(await noHScroll(page)).toBe(true);
    });
  }
}

test("390px: a 200 character model name does not widen the page; the file opens on demand", async ({ page }) => {
  await open(page, "light", 390);
  const long = "m".repeat(200);
  await page.getByRole("textbox", { name: "Name" }).fill("long_one");
  await page.getByRole("textbox", { name: "What to build" }).fill(long);
  const file = page.locator("details");
  await expect(file).not.toHaveAttribute("open", "");
  await file.locator("summary").click();
  await expect(file).toContainText(long);
  expect(await noHScroll(page)).toBe(true);
});

test("the keyboard alone creates the pull request, once", async ({ page }) => {
  const server = await open(page, "light", 1440);
  await fill(page);
  await create(page).focus();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(new RegExp(`/pipelines/${WS}/jobs/changes/${PROJECT}/`));
  expect(server.creates()).toHaveLength(1);
});
