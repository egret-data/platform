import { test, expect } from "@playwright/test";
import { settled } from "./settled";
import { mkdirSync } from "node:fs";
import { FakeDbtServer } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { CAT_ORDERS } from "../../src/components/dbt/__tests__/fakeCatalog";
import { go, mockApi, noHScroll } from "./dbtMock";

/**
 * Catalog in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`; the real routes are 501
 * stubs for now). Proves layout and flows; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? `${process.env.HOME}/tmp-p45/shots`;
const PERMS = ["dbt:read", "dbt:run:read", "dbt:environment:read", "dbt:cr:read", "dbt:job:run", "dbt:develop"];
const node = (tab?: string) => `catalog/p1/${encodeURIComponent(CAT_ORDERS)}${tab ? `?tab=${tab}` : ""}`;

test.describe("dbt Catalog on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  function fresh() {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.seedObservability();
    return server;
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`the list: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, fresh());
        await go(page, "catalog", theme, width);
        await expect(page.getByTestId(`node-${CAT_ORDERS}`)).toBeVisible();
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/catalog-list-${theme}-${width}.png` });
      });
    }
  }

  test("opens a node from the list and walks the six tabs", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "catalog");
    await page.getByRole("link", { name: "orders_enriched" }).click();
    await expect(page.getByTestId("node-table")).toHaveText("lake.prod.orders_enriched");
    await page.screenshot({ path: `${SHOTS}/catalog-node-overview-light.png` });
    for (const [tab, marker] of [["Runs", "runs-chart"], ["Tests", "tests-table"], ["Freshness", "freshness-current"], ["Lineage", "lineage-graph"], ["Cost", "cost-tab"]] as const) {
      await page.getByRole("tab", { name: tab }).click();
      await expect(page.getByTestId(marker)).toBeVisible();
      await expect(page).toHaveURL(new RegExp(`tab=${tab.toLowerCase()}`));
    }
  });

  for (const [tab, marker] of [["runs", "runs-chart"], ["tests", "tests-table"], ["freshness", "freshness-current"], ["lineage", "lineage-graph"]] as const) {
    test(`the ${tab} tab fits at 768px in the dark theme`, async ({ page }) => {
      await mockApi(page, fresh());
      await go(page, node(tab), "dark", 768);
      await expect(page.getByRole("tab", { name: tab, exact: false })).toHaveAttribute("data-state", "active");
      // The tab's own content, not only the tab: an empty panel never scrolls sideways.
      await expect(page.getByTestId(marker)).toBeVisible();
      await settled(page);
      expect(await noHScroll(page)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/catalog-node-${tab}-dark-768.png` });
    });
  }

  test("a source's freshness policy is shown as YAML to copy, nothing is saved", async ({ page }) => {
    const server = fresh();
    await mockApi(page, server);
    await go(page, `catalog/p1/${encodeURIComponent("source.shop.raw.orders")}?tab=freshness`);
    await page.getByRole("button", { name: "Change freshness policy" }).click();
    await page.screenshot({ path: `${SHOTS}/catalog-freshness-dialog.png` });
    await page.getByRole("button", { name: "Show the YAML" }).click();
    await expect(page.getByTestId("snippet-yaml")).toContainText("freshness");
    await page.screenshot({ path: `${SHOTS}/catalog-freshness-snippet.png` });
    expect(server.obs.catalog.snippetAsked).toHaveLength(1);
  });

  test("a model has no freshness button and is told the rule goes on a source", async ({ page }) => {
    const server = fresh();
    await mockApi(page, server);
    await go(page, `catalog/p1/${encodeURIComponent("seed.shop.country_codes")}?tab=freshness`);
    await expect(page.getByTestId("freshness-empty")).toContainText("written for a source, not for a model");
    await expect(page.getByRole("button", { name: /freshness policy/ })).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/catalog-freshness-model.png` });
    expect(server.obs.catalog.snippetAsked).toHaveLength(0);
  });

  test("a node that is gone says so", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "catalog/p1/model.shop.nope");
    await expect(page.getByText("This node is not in the release this environment runs.")).toBeVisible();
  });

  test("a server that answers 501 leaves the page standing", async ({ page }) => {
    const server = fresh();
    server.obs.catalog.listReply = { status: 501, body: { error: "not implemented", code: "not_implemented" } };
    await mockApi(page, server);
    await go(page, "catalog");
    await expect(page.getByText("The catalog is not available on this server yet.")).toBeVisible();
  });

  test("the sidebar lights Catalog on a node page", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, node());
    await expect(page.getByRole("link", { name: "Assets & catalog", exact: true }).first()).toHaveAttribute("aria-current", "page");
  });
});
