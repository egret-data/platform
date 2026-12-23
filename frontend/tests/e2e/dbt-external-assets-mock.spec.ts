import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { PROD_ENV_ID, STG_ENV_ID } from "../../src/components/dbt/__tests__/fakeBackfills";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";
import { pipelineRunDtos } from "../../src/components/dbt/__tests__/fakePipelineRuns";

/**
 * The G2 external assets tab and the run step condition chips in a real browser, against the
 * in-memory mock of the API. Proves layout and the flows; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS
 * (default /tmp/g2-ui-shots), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/g2-ui-shots";
const PERMS = ["dbt:read", "dbt:run:read", "dbt:environment:read"];
const LONG_NAME = `ext.${"a".repeat(127)}`;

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
    if (path === `/api/ws/${WS}/databases`) return json(server.connections);
    if (path === `/api/ws/${WS}/members`) {
      return json([
        { principal_type: "user", principal_id: "u-publisher-0001", role: "ws_editor", principal_name: "publisher@example.com", granted_by_name: null, added_at: "2026-12-01T00:00:00Z", is_platform_admin: false },
        { principal_type: "user", principal_id: "u-staging-0002", role: "ws_editor", principal_name: "staging@example.com", granted_by_name: null, added_at: "2026-12-01T00:00:00Z", is_platform_admin: false },
      ]);
    }
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440, height = 900) {
  await page.clock.install({ time: new Date(RUNS_NOW) });
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}

const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);

function runWithCondition(conditionStatus: Record<string, unknown> | undefined, id = "r-condition") {
  const base = pipelineRunDtos()[0] as Record<string, any>;
  return {
    ...base,
    id,
    status: "running",
    finished_at: null,
    pipeline: "daily_sales",
    steps: [
      {
        index: 0,
        command: "wait_asset",
        status: "running",
        step_id: "wait_inputs",
        step_type: "wait_asset",
        label: "Wait for inputs",
        kind: "asset",
        attempts: 1,
        ...(conditionStatus ? { condition_status: conditionStatus } : {}),
      },
    ],
  };
}

function fresh() {
  const server = new FakeDbtServer({ permissions: PERMS });
  server.seedPipelineRuns();
  server.externalAssets.push(
    { name: "ext.sales_raw", description: "Sales landing zone from the ingest job", created_at: "2026-12-10T08:00:00Z", last_published_at: "2026-12-15T09:00:00Z" },
    { name: LONG_NAME, description: "A long external asset name", created_at: "2026-12-11T08:00:00Z", last_published_at: null },
  );
  server.setExternalAssetHistory(PROD_ENV_ID, "ext.sales_raw", [
    { partition_key: "2026-12-15", published_at: "2026-12-15T09:00:00Z", published_by: "u-publisher-0001", run_id: null },
    { partition_key: "2026-12-14", published_at: "2026-12-14T09:00:00Z", published_by: null, run_id: "r-failed" },
  ]);
  server.setExternalAssetHistory(STG_ENV_ID, "ext.sales_raw", [
    { partition_key: "2026-12-16", published_at: "2026-12-16T09:00:00Z", published_by: "u-staging-0002", run_id: null },
  ]);
  return server;
}

test.describe("dbt external assets tab and condition chips on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768] as const) {
      test(`assets tab: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, fresh());
        await go(page, `${PROJECT}?tab=assets`, theme, width, width < 1000 ? 1100 : 900);
        await expect(page.getByTestId("external-assets-table")).toBeVisible();
        await expect(page.getByTestId("asset-history-table")).toBeVisible();
        await expect(page.getByTestId("asset-history-scope")).toHaveText("ext.sales_raw · prod");
        const longName = page.getByTitle(LONG_NAME);
        await expect(longName).toBeVisible();
        expect(await longName.evaluate((el) => {
          const box = el.getBoundingClientRect();
          return el.scrollWidth > el.clientWidth && box.width <= 288;
        })).toBe(true);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/assets-${theme}-${width}.png`, fullPage: true });
      });
    }
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768] as const) {
      test(`condition chips with 32 leaves: ${theme} ${width}px`, async ({ page }) => {
        const server = fresh();
        const satisfied = Array.from({ length: 15 }, (_, i) => `marts.leaf_${String(i).padStart(2, "0")}`);
        satisfied.push(LONG_NAME);
        const missing = Array.from({ length: 16 }, (_, i) => `ext.leaf_${String(i).padStart(2, "0")}`);
        server.runs.unshift(runWithCondition({ satisfied, missing }) as never);
        await mockApi(page, server);
        await go(page, `runs/${PROJECT}/r-condition`, theme, width, 1000);
        const status = page.getByTestId("condition-status");
        await expect(status).toBeVisible();
        await expect(status.locator("[data-status-tone]")).toHaveCount(32);
        await expect(page.getByTestId("condition-satisfied")).toContainText("marts.leaf_00");
        await expect(page.getByTestId("condition-missing")).toContainText("ext.leaf_15");
        // The 131-character leaf is clipped to its chip (max-w-64 = 256px) and the whole name is in its tooltip.
        const longChip = page.getByTitle(LONG_NAME);
        await expect(longChip).toBeVisible();
        expect(await longChip.evaluate((el) => {
          const text = el.querySelector("span");
          const box = el.getBoundingClientRect();
          return !!text && text.scrollWidth > text.clientWidth && box.width <= 256;
        })).toBe(true);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/chips-${theme}-${width}.png`, fullPage: true });
      });
    }
  }

  // jsdom has no layout, so the unit test can only see the classes; this measures the boxes.
  for (const width of [1440, 768, 375] as const) {
    test(`a long chip stays inside its group and the chip row: ${width}px`, async ({ page }) => {
      const server = fresh();
      server.runs.unshift(runWithCondition({ satisfied: ["marts.orders", LONG_NAME], missing: [LONG_NAME.replace("ext.", "ext.b")] }) as never);
      await mockApi(page, server);
      await go(page, `runs/${PROJECT}/r-condition`, "light", width, 1000);
      const status = page.getByTestId("condition-status");
      await expect(status).toBeVisible();
      await expect(status.locator("[data-status-tone]")).toHaveCount(3);
      const overflows = await status.evaluate((row) => {
        const inside = (inner: DOMRect, outer: DOMRect) =>
          inner.left >= outer.left - 0.5 && inner.right <= outer.right + 0.5;
        const rowBox = row.getBoundingClientRect();
        const bad: string[] = [];
        for (const group of Array.from(row.querySelectorAll<HTMLElement>('[role="group"]'))) {
          const groupBox = group.getBoundingClientRect();
          if (!inside(groupBox, rowBox)) bad.push(`group ${group.dataset.testid} leaves the row`);
          for (const chip of Array.from(group.querySelectorAll<HTMLElement>("[data-status-tone]"))) {
            const box = chip.getBoundingClientRect();
            if (!inside(box, groupBox)) bad.push(`chip ${chip.title.slice(0, 12)} leaves its group`);
            if (!inside(box, rowBox)) bad.push(`chip ${chip.title.slice(0, 12)} leaves the row`);
            if (chip.scrollWidth > chip.clientWidth + 1) bad.push(`chip ${chip.title.slice(0, 12)} overflows itself`);
          }
        }
        return bad;
      });
      expect(overflows).toEqual([]);
      expect(await noHScroll(page)).toBe(true);
    });
  }

  test("an older server without condition_status shows no chips", async ({ page }) => {
    const server = fresh();
    server.runs.unshift(runWithCondition(undefined, "r-no-condition") as never);
    await mockApi(page, server);
    await go(page, `runs/${PROJECT}/r-no-condition`);
    await expect(page.getByRole("button", { name: /Wait for inputs/ })).toBeVisible();
    await expect(page.getByTestId("condition-status")).toHaveCount(0);
  });

  test("switching the environment switches the publish history", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, `${PROJECT}?tab=assets`);
    await expect(page.getByTestId("asset-history-table")).toContainText("2026-12-15");
    await page.getByRole("combobox", { name: "Environment" }).click();
    await page.getByRole("option", { name: "stg" }).click();
    await expect(page.getByTestId("asset-history-table")).toContainText("2026-12-16");
    await expect(page.getByTestId("asset-history-table")).not.toContainText("2026-12-15");
    await expect(page.getByTestId("asset-history-scope")).toHaveText("ext.sales_raw · stg");
  });
});
