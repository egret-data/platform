import { test, expect } from "@playwright/test";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { mockApi } from "./dbtMock";

/**
 * Pipelines as a top-level app, on the in-memory mock API: the two old URL prefixes redirect to
 * `/pipelines/:ws/...` keeping query and hash, and the header switcher offers Pipelines only with `dbt:read`.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on EGRET_E2E_BASE_URL (default :5173).
 */
test.describe("Pipelines app on the mock API", () => {
  test.skip(process.env.EGRET_E2E_DBT_MOCK !== "1", "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(60_000);

  const open = async (page: import("@playwright/test").Page, perms: string[]) => {
    const server = new FakeDbtServer({ permissions: perms });
    server.seedObservability();
    await mockApi(page, server);
  };

  const REDIRECTS: [string, string][] = [
    [`/explore/${WS}/dbt/health?section=freshness`, `/pipelines/${WS}/health?section=freshness`],
    [`/explore/${WS}/dbt/deploy?project=p1#top`, `/pipelines/${WS}/deploy?project=p1#top`],
    [`/explore/${WS}/dbt/runs?status=error`, `/pipelines/${WS}/runs?status=error`],
    [`/explore/${WS}/dbt`, `/pipelines/${WS}/projects`],
    [`/explore/${WS}/pipelines/runs?status=error#x`, `/pipelines/${WS}/runs?status=error#x`],
    [`/explore/${WS}/pipelines/health?section=tests`, `/pipelines/${WS}/health?section=tests`],
  ];
  for (const [from, to] of REDIRECTS) {
    test(`${from} -> ${to}`, async ({ page }) => {
      await open(page, ["dbt:read", "dbt:run:read", "dbt:environment:read", "dbt:cr:read"]);
      await page.goto(from);
      await expect.poll(() => new URL(page.url()).pathname + new URL(page.url()).search + new URL(page.url()).hash).toBe(to);
      await expect(page.getByRole("link", { name: "Pipelines" }).first()).toBeVisible();
    });
  }

  test("a reader with dbt:read sees the Pipelines entry in the header and it opens the area", async ({ page }) => {
    await open(page, ["dbt:read", "dbt:run:read"]);
    await page.goto(`/explore/${WS}`);
    const entry = page.getByRole("navigation", { name: "Apps" }).getByRole("link", { name: "Pipelines" });
    await expect(entry).toHaveAttribute("href", `/pipelines/${WS}`);
    await entry.click();
    await expect(page).toHaveURL(new RegExp(`/pipelines/${WS}$`));
  });

  test("without dbt:read there is no Pipelines entry", async ({ page }) => {
    await open(page, ["workspace:read"]);
    await page.goto(`/explore/${WS}`);
    await expect(page.getByRole("link", { name: "Explorer" }).or(page.getByLabel("Workspace")).first()).toBeVisible();
    await expect(page.getByRole("link", { name: "Pipelines" })).toHaveCount(0);
  });
});
