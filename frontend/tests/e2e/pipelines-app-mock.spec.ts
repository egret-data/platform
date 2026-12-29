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

  const SHOTS = process.env.EGRET_E2E_SHOTS;
  const shot = async (page: import("@playwright/test").Page, name: string) => {
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
  };

  test("Home shows the flow stepper and each step opens its page", async ({ page }) => {
    await open(page, ["dbt:read", "dbt:run:read", "dbt:cr:read", "dbt:release:read"]);
    await page.goto(`/pipelines/${WS}/home`);
    const stepper = page.getByTestId("flow-stepper");
    await expect(stepper).toBeVisible();
    await expect(stepper.getByRole("listitem")).toHaveText([/Design/, /Develop/, /Pull requests/, /Deploy/, /Operate/]);
    await shot(page, "pipelines-home-stepper");
    await stepper.getByRole("link", { name: /Pull requests/ }).click();
    await expect(page).toHaveURL(new RegExp(`/pipelines/${WS}/changes$`));
  });

  test("Connections lists databases read-only and links to workspace settings", async ({ page }) => {
    await open(page, ["dbt:read", "dataset:read", "workspace:manage_members"]);
    await page.route(`**/api/ws/${WS}/databases`, (route) =>
      route.fulfill({
        json: [
          { id: "d1", name: "core-pg", engine: "postgres", host: "core.internal", port: 5432, status: "ok", delegated: false },
          { id: "d2", name: "starrocks-1", engine: "starrocks", host: "sr.internal", port: 9030, status: "ok", delegated: false },
        ],
      }),
    );
    await page.goto(`/pipelines/${WS}/connections`);
    await expect(page.getByRole("heading", { name: "Connections" })).toBeVisible();
    await expect(page.getByText("core-pg")).toBeVisible();
    await expect(page.getByText("sr.internal:9030")).toBeVisible();
    await expect(page.getByRole("link", { name: "Connections" }).first()).toBeVisible();
    await shot(page, "pipelines-connections");
    await expect(page.getByRole("link", { name: "Manage connections" })).toHaveAttribute("href", `/explore/${WS}/settings/engines`);
  });
  for (const [who, perms] of [
    ["a viewer (dataset:read)", ["dbt:read", "dataset:read"]],
    ["an editor (query:run)", ["dbt:read", "query:run"]],
  ] as const) {
    test(`${who} sees Connections in the sidebar and can open it`, async ({ page }) => {
      await open(page, [...perms]);
      await page.route(`**/api/ws/${WS}/databases`, (route) => route.fulfill({ json: [{ id: "d2", name: "lake", engine: "trino", delegated: false }] }));
      await page.goto(`/pipelines/${WS}`);
      const link = page.getByTestId("app-sidebar").getByRole("link", { name: "Connections" });
      await expect(link).toBeVisible();
      await link.click();
      await expect(page.getByText("lake")).toBeVisible();
    });
  }

  test("with neither dataset:read nor query:run there is no Connections entry, and the URL says Forbidden", async ({ page }) => {
    await open(page, ["dbt:read", "dbt:run:read"]);
    await page.goto(`/pipelines/${WS}`);
    await expect(page.getByTestId("app-sidebar").getByRole("link", { name: "Settings" })).toBeVisible();
    await expect(page.getByTestId("app-sidebar").getByRole("link", { name: "Connections" })).toHaveCount(0);
    await page.goto(`/pipelines/${WS}/connections`);
    await expect(page.getByText("You need permission to read connections in this workspace.")).toBeVisible();
  });
});
