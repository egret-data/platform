import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";

/**
 * The pipeline editor in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`;
 * the real routes are 501 stubs for now). Proves layout and the rerun flow; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-pipeline-editor-shots";
const PERMS = ["dbt:read", "dbt:develop"];

async function mockApi(page: Page, server: FakeDbtServer) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab"], permissions: server.permissions }]);
    }
    if (path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "StarRocks dev", kind: "starrocks" }]);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440, height = 1500) {
  await page.clock.install({ time: new Date(RUNS_NOW) });
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}
const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
const EDIT = `${PROJECT}/pipelines/daily_sales/edit`;

test.describe("dbt pipeline editor on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`design, a problem, and code: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
        await go(page, EDIT, theme, width, width < 1000 ? 1900 : 1500);
        await page.getByTestId("step-list").getByText("build_marts").click();
        await expect(page.getByTestId("selector-matches")).toContainText("Matches 4 models");
        await expect(page.getByTestId("validation")).toHaveText("Valid");
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/editor-design-${theme}-${width}.png`, fullPage: true });

        await page.getByTestId("step-list").getByText("wait_raw_orders").click();
        await page.getByLabel("Asset", { exact: true }).fill("");
        await expect(page.getByTestId("problems")).toContainText("Choose the asset to wait for.");
        await expect(page.getByTestId("validation")).toHaveText("1 problem");
        await page.screenshot({ path: `${SHOTS}/editor-problem-${theme}-${width}.png`, fullPage: true });

        await page.getByRole("tab", { name: "Code" }).click();
        await expect(page.getByLabel("Pipeline YAML")).toContainText("name: daily_sales");
        await expect(page.getByTestId("validation")).not.toHaveText("Checking");
        await expect(page).toHaveURL(/tab=code/);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/editor-code-${theme}-${width}.png`, fullPage: true });
      });
    }
  }

  test("a file with comments opens locked, and a viewer cannot edit", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.pipelines.setYaml("# keep me\nname: daily_sales\nsteps:\n  - id: a\n    type: dbt.build\n");
    await mockApi(page, server);
    await go(page, EDIT);
    await expect(page.getByTestId("pipeline-comments")).toBeVisible();
    const viewer = new FakeDbtServer({ permissions: ["dbt:read"] });
    await mockApi(page, viewer);
    await page.goto(`/explore/${WS}/dbt/${EDIT}`);
    await expect(page.getByTestId("pipeline-readonly")).toBeVisible();
  });
});
