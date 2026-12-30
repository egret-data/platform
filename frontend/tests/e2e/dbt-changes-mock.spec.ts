import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";

/**
 * dbt change requests and CI in a real browser, against the IN-MEMORY MOCK of the API
 * (`FakeDbtServer`; the real routes are 501 stubs for now). Proves layout and the three main flows;
 * proves nothing about the real backend. Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173.
 * Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-changes-shots), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-changes-shots";
const PERMS = ["dbt:read", "dbt:manage", "dbt:develop", "dbt:cr:read", "dbt:cr:create", "dbt:ci:run", "dbt:ci:preview"];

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
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: path.endsWith("/log") ? "text/plain" : "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440) {
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}

test.describe("dbt change requests on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  function fresh() {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.seedChangeRequests();
    return server;
  }

  test("create a change request from the Studio, pushing the branch first", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: PERMS, branch: "feature/new-thing" });
    server.seedChangeRequests();
    await mockApi(page, server);
    await go(page, "p1/studio");
    // The session is on a branch with no request; the status bar offers to open one.
    await page.getByTestId("dbt-status-create-cr").click();
    await page.getByLabel("Title").fill("My change");
    await page.getByRole("button", { name: "Create pull request" }).click();
    await expect(page.getByText("This branch is not on the remote repository yet.")).toBeVisible();
    await page.getByRole("button", { name: "Push branch and create" }).click();
    await expect(page).toHaveURL(/\/pipelines\/acme\/changes\/p1\/\d+/);
    await expect(page.getByText(/My change/).first()).toBeVisible();
  });

  test("open a new pull request from the list", async ({ page }) => {
    const server = fresh();
    server.remoteBranches.add("feature/new-thing");
    server.remoteBranches.add("fix/other");
    await mockApi(page, server);
    await go(page, "changes");
    await page.getByRole("button", { name: "New pull request" }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel("Branch to merge").fill("feat");
    await expect(dialog.getByRole("button", { name: "fix/other" })).toHaveCount(0);
    await dialog.getByRole("button", { name: "feature/new-thing" }).click();
    await expect(dialog.getByLabel("Title")).toHaveValue("feature new thing");
    await page.screenshot({ path: `${SHOTS}/new-pull-request.png` });
    await dialog.getByRole("button", { name: "Create pull request" }).click();
    await expect(page).toHaveURL(/\/changes\/p1\/13/);
  });

  test("view the five checks and a log", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "changes/p1/11?tab=checks");
    await expect(page.getByTestId("ci-checks").getByRole("listitem")).toHaveCount(5);
    await page.getByTestId("ci-check-slim-build").getByRole("button", { name: /Slim build/ }).click();
    await expect(page.getByRole("textbox", { name: "Slim build log" })).toHaveValue(/customer_id/);
    await expect(page.getByText("ci_failed")).toHaveCount(0);
  });

  test("view the plan without a cost section", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "changes/p1/12?tab=plan");
    await expect(page.getByTestId("plan-added")).toHaveText("1");
    await expect(page.getByText("finance_dashboard")).toBeVisible();
    await expect(page.getByTestId("plan-cost")).toHaveCount(0);
  });

  test("data diff: a model whose values are all masked says it cannot be compared", async ({ page }) => {
    const server = fresh();
    server.seedDataDiff("masked");
    await mockApi(page, server);
    await go(page, "changes/p1/12?tab=checks");
    await expect(page.getByTestId("data-diff-model-customers_pii")).toContainText("Values are masked for you, so they can't be compared.");
    await page.getByTestId("data-diff").screenshot({ path: `${SHOTS}/data-diff-masked.png` });
  });

  test("data diff: the hint when off, counts and 'masked' when on", async ({ page }) => {
    const server = fresh();
    await mockApi(page, server);
    await go(page, "changes/p1/12?tab=checks");
    await expect(page.getByTestId("data-diff-off")).toContainText("checks.data_diff.enabled: true");
    await page.getByTestId("data-diff").screenshot({ path: `${SHOTS}/data-diff-off.png` });

    const on = fresh();
    on.seedDataDiff("ok");
    await page.unrouteAll();
    await mockApi(page, on);
    await go(page, "changes/p1/12?tab=checks");
    await expect(page.getByTestId("data-diff-model-orders_daily")).toBeVisible();
    await expect(page.getByTestId("data-diff-row-filter")).toBeVisible();
    await expect(page.getByTestId("data-diff-model-orders_daily").getByText("masked")).toBeVisible();
    await page.getByTestId("data-diff").screenshot({ path: `${SHOTS}/cr-data-diff-light.png` });
    await go(page, "changes/p1/12?tab=checks", "dark", 600);
    await expect(page.getByTestId("data-diff-model-orders_daily")).toBeVisible();
    await page.getByTestId("data-diff").screenshot({ path: `${SHOTS}/cr-data-diff-narrow-dark.png` });
  });

  for (const [theme, width] of [["light", 1440], ["dark", 1440], ["light", 768]] as const) {
    test(`screenshots ${theme} ${width}`, async ({ page }) => {
      const server = fresh();
      await mockApi(page, server);
      const tag = `${theme}-${width}`;
      await go(page, "changes", theme, width);
      await expect(page.getByTestId("cr-row-12")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/changes-${tag}.png` });
      await go(page, "changes/p1/11?tab=checks", theme, width);
      await page.getByTestId("ci-check-slim-build").getByRole("button", { name: /Slim build/ }).click();
      await expect(page.getByRole("textbox", { name: "Slim build log" })).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/cr-checks-${tag}.png` });
      await go(page, "changes/p1/12?tab=plan", theme, width);
      await expect(page.getByTestId("plan-added")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/cr-plan-${tag}.png` });
      await go(page, "p1?tab=git", theme, width);
      await expect(page.getByTestId("git-connection")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/git-connection-${tag}.png` });
    });
  }

  // QA notes on a narrow screen. EGRET_E2E_TAG=before|after names the screenshots for a before/after pair.
  test("changes list, preview retry and Git Save on 768px", async ({ page }) => {
    const tag = process.env.EGRET_E2E_TAG ?? "after";
    const server = fresh();
    await mockApi(page, server);
    await go(page, "changes", "light", 768);
    await expect(page.getByTestId("cr-row-12")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/ux-changes-768-${tag}.png`, fullPage: true });
    if (tag === "after") {
      await expect(page.getByTestId("cr-row-12")).toContainText("Linh Tran");
      const sideways = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
      expect(sideways, "the Pull requests list scrolls sideways at 768px").toBe(false);
    }
    server.previewFailure = { status: 409, code: "preview_failed", message: "engine down" };
    await go(page, "changes/p1/12?tab=preview", "light", 768);
    await page.getByRole("button", { name: "Show first rows" }).click();
    await expect(page.getByTestId("preview-error")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/ux-preview-error-768-${tag}.png`, fullPage: true });
    if (tag === "after") {
      server.previewFailure = null;
      await page.getByRole("button", { name: "Try again" }).click();
      await expect(page.getByText("10432.50")).toBeVisible();
    }
    await go(page, "p1?tab=git", "light", 768);
    await expect(page.getByTestId("git-connection")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/ux-git-save-768-${tag}.png`, fullPage: true });
  });
});
