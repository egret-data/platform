import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { FIXED_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";

/**
 * Backfill approval, reject and cancel in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`;
 * the real routes are 501 stubs for now). Proves layout and the flows; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-backfill-control-shots";
const PERMS = ["dbt:read", "dbt:run:read", "pipeline:manage", "dbt:job:run", "pipeline:backfill", "dbt:deploy"];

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

async function go(page: Page, path: string, theme: "light" | "dark", width: number) {
  await page.clock.install({ time: new Date(FIXED_NOW) });
  await page.setViewportSize({ width, height: width < 1000 ? 1500 : 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}
const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);

test.describe("dbt backfill approval and cancel on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    test(`self-requested backfill: Approve and Reject are locked with the reason: ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: PERMS });
      server.wsRuns.seed();
      server.seedPipelineRuns();
      server.backfills.seedAwaitingApproval(true);
      await mockApi(page, server);
      await go(page, `backfills/${PROJECT}/bf-wait`, theme, 1440);
      await expect(page.getByTestId("bf-approve")).toBeDisabled();
      await expect(page.getByTestId("bf-reject")).toBeDisabled();
      await expect(page.getByTestId("bf-reject").locator("..")).toHaveAttribute("title", /someone else has to approve or reject it/);
      await page.screenshot({ path: `${SHOTS}/backfill-self-requested-${theme}.png`, clip: { x: 0, y: 0, width: 1440, height: 900 } });
    });
  }

  for (const theme of ["light", "dark"] as const) {
    test(`paused backfill: Resume stays, Pause is gone: ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: PERMS });
      server.wsRuns.seed();
      server.seedPipelineRuns();
      server.backfills.seedRunningBackfill();
      await mockApi(page, server);
      await go(page, `backfills/${PROJECT}/bf-1`, theme, 1440);
      await page.getByTestId("bf-pause").click();
      await expect(page.getByTestId("bf-resume")).toBeVisible();
      await expect(page.getByTestId("bf-pause")).toHaveCount(0);
      await page.waitForTimeout(400);
      await page.screenshot({ path: `${SHOTS}/backfill-paused-${theme}.png` });
    });
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`approve, reject and cancel: ${theme} ${width}px`, async ({ page }) => {
        const server = new FakeDbtServer({ permissions: PERMS });
        server.wsRuns.seed();
        server.seedPipelineRuns();
        server.backfills.seedAwaitingApproval();
        server.backfills.seedRunningBackfill();
        await mockApi(page, server);
        await go(page, `backfills/${PROJECT}/bf-wait`, theme, width);
        await expect(page.getByTestId("approval-note")).toBeVisible();
        await expect(page.getByTestId("bf-approve")).toBeEnabled();
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/backfill-approval-${theme}-${width}.png`, fullPage: width < 1000 });

        await page.getByTestId("bf-reject").click();
        await expect(page.getByTestId("bf-reject-confirm")).toBeDisabled();
        await page.getByTestId("bf-reject-reason").fill("The range starts before the pipeline did.");
        await expect(page.getByTestId("bf-reject-confirm")).toBeEnabled();
        await page.waitForTimeout(600);
        await page.screenshot({ path: `${SHOTS}/backfill-reject-${theme}-${width}.png` });
        await page.keyboard.press("Escape");

        await page.getByTestId("bf-approve").click();
        await expect(page.getByTestId("approval-note")).toBeHidden();

        await page.goto(`/explore/${WS}/dbt/backfills/${PROJECT}/bf-1`);
        await page.getByTestId("bf-cancel").click();
        await page.getByTestId("bf-include-running").click();
        await expect(page.getByText("Days that are running now are stopped too.")).toBeVisible();
        await page.screenshot({ path: `${SHOTS}/backfill-cancel-${theme}-${width}.png` });
      });
    }
  }

  test("a rejected backfill shows who rejected it, when, and why", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.wsRuns.seed();
    server.seedPipelineRuns();
    server.backfills.seedAwaitingApproval();
    await mockApi(page, server);
    await go(page, `backfills/${PROJECT}/bf-wait`, "light", 1440);
    await page.getByTestId("bf-reject").click();
    await page.getByTestId("bf-reject-reason").fill("The range starts before the pipeline did.");
    await page.getByTestId("bf-reject-confirm").click();
    await expect(page.getByTestId("rejected-note")).toContainText("Rejected by");
    await expect(page.getByTestId("rejected-reason")).toHaveText("The range starts before the pipeline did.");
    await page.screenshot({ path: `${SHOTS}/backfill-rejected-light-1440.png`, clip: { x: 0, y: 0, width: 1440, height: 700 } });
  });
});
