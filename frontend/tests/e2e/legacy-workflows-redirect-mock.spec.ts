import { test, expect, type Page } from "@playwright/test";
import { legacyWorkflowsBase } from "../../src/lib/legacyWorkflowsRoutes";

/**
 * Old workflow addresses redirect to the Pipelines → Legacy workflows base in a real browser,
 * against a minimal in-memory mock of the API. Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const WS = "acme";
const PERMS = ["workflow:manage", "workflow:read"];

async function mockApi(page: Page) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const path = new URL(route.request().url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["workflows"], permissions: PERMS }]);
    }
    if (path === `/api/ws/${WS}/workflows/flows`) return json([]);
    return json({ error: "not mocked" }, 404);
  });
}

test.describe("legacy workflow redirects on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);

  test("encoded path segments stay path, not query or hash", async ({ page }) => {
    await mockApi(page);
    await page.goto("/explore/acme/settings/advanced/workflow-engine/flows/a%3Fb%23c%25/edit?x=a%2Bb&y=%23#sec%20tion");
    await expect(page).toHaveURL(
      `${legacyWorkflowsBase(WS)}/flows/a%3Fb%23c%25/edit?x=a%2Bb&y=%23#sec%20tion`,
    );
    await expect(page.getByTestId("workflow-engine-banner")).toBeVisible();
  });

  test("matches the old settings base case-insensitively", async ({ page }) => {
    await mockApi(page);
    await page.goto("/explore/acme/Settings/Advanced/Workflow-Engine/flows/f-1/edit?tab=logs#h");
    await expect(page).toHaveURL(`${legacyWorkflowsBase(WS)}/flows/f-1/edit?tab=logs#h`);
    await expect(page.getByTestId("workflow-engine-banner")).toBeVisible();
  });

  test("a trailing-slash old workflow base still redirects once, keeping query and hash", async ({ page }) => {
    await mockApi(page);
    await page.goto("/explore/acme/workflows/?x=1#h");
    await expect(page).toHaveURL(`${legacyWorkflowsBase(WS)}/flows?x=1#h`);
    await expect(page.getByRole("heading", { level: 1, name: "Flows" })).toBeVisible();
    await expect(page.getByText("No legacy flows")).toBeVisible();
    await expect(page.getByTestId("list-skeleton")).toHaveCount(0);
  });
});
