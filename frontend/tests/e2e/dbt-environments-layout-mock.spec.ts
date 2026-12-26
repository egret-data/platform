import { test, expect, type Locator, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { go, mockApi } from "./dbtMock";

/**
 * #1350: layout faults of a dbt project's Environments and Jobs tabs, measured in a real browser on
 * the IN-MEMORY MOCK of the API. Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-environments-layout-shots";
const THEMES = ["light", "dark"] as const;
const PERMS = [
  "dbt:read", "dbt:manage", "dbt:policy:manage", "dbt:environment:read", "dbt:environment:manage", "dbt:release:read",
  "dbt:job:read", "dbt:job:manage", "dbt:job:run", "dbt:run:read", "secret:use", "secret:read",
];
const env = (id: string, name: string, deployment_type: string, wap: object) => ({
  id, project_id: PROJECT, name, kind: "deployment", deployment_type, git_ref: null, target_catalog: "analytics", target_schema: name === "prod" ? "marts" : "staging",
  dbt_version: "1.9.4", env_vars: {}, run_as: { principal: `dbt-${name}-runner` }, job_count: 0, state: { at: "2026-12-01T00:00:00Z" }, release_id: null, wap,
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
});

function serverFor(engine: "trino" | "starrocks") {
  const server = new FakeDbtServer({
    permissions: PERMS, engineKind: engine,
    connections: [{ id: "db1", name: "Trino prod", engine: "trino", delegated: true }, { id: "db2", name: "StarRocks dev", engine: "starrocks", delegated: true }],
  });
  server.environments.push(env("env1", "prod", "production", { enabled: engine === "trino", adopted: false }), env("env2", "staging", "staging", { enabled: false, adopted: false }));
  return server;
}

async function openTab(page: Page, server: FakeDbtServer, tab: string, theme: (typeof THEMES)[number], width: number) {
  await mockApi(page, server);
  await page.route((u) => /^\/api\/.*secrets$/.test(u.pathname), (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify([{ name: "warehouse-password" }, { name: "stale-secret" }]) }));
  await go(page, `${PROJECT}?tab=${tab}`, theme, width);
}

const box = async (l: Locator) => {
  const b = await l.boundingBox();
  if (!b) throw new Error("not painted");
  return { ...b, right: b.x + b.width, bottom: b.y + b.height };
};
/** How many lines of text the element paints. */
const lines = (l: Locator) => l.evaluate((e) => {
  const range = document.createRange();
  range.selectNodeContents(e);
  return new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size;
});

test.describe("#1350 dbt Environments and Jobs layout, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of THEMES) for (const engine of ["trino", "starrocks"] as const) for (const width of [390, 768, 1280, 1580]) {
    test(`environments: notes are readable and the State column shows, ${engine} ${width}px ${theme}`, async ({ page }) => {
      await openTab(page, serverFor(engine), "environments", theme, width);
      const table = page.getByTestId("environments-table");
      await expect(table).toBeVisible({ timeout: 60_000 });
      await page.screenshot({ path: `${SHOTS}/environments-${engine}-${width}-${theme}.png` });
      const note = engine === "starrocks" ? page.getByTestId("wap-unavailable-prod") : page.getByText("The first deployment moves the existing tables.");
      const label = page.getByTestId("engine-runtime-prod").locator("span").last();
      expect(await lines(label), "lines of the Workflows engine label").toBeLessThanOrEqual(3);
      if (width >= 768) {
        const actions = await box(page.getByRole("button", { name: "Who can deploy to prod" }).locator("xpath=ancestor::td"));
        expect((await box(note)).right, "the safe publish note ends before the actions").toBeLessThanOrEqual(actions.x);
        if (width >= 1024) {
          expect((await box(page.getByRole("columnheader", { name: "State" }))).right, "State ends before the actions").toBeLessThanOrEqual(actions.x + 1);
        }
      }
    });
  }
});
