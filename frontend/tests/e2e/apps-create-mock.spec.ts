import { test, expect, type Page } from "@playwright/test";

/**
 * KI-041 in a real browser, against an in-memory mock of the apps API: the Create app
 * dialog sends an optional Description and the Connection picker's database name, and the
 * picker separates a load error (with Retry) from an empty list.
 * Proves the UI, not the backend. Opt-in: EGRET_E2E_APPS_CREATE_MOCK=1 with Vite on
 * EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_APPS_CREATE_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const WS = "acme";

const DATABASE = { id: "db-1", name: "trino-demo", engine: "trino", delegated: false };

const created = (name: string, description: string) => ({
  id: "a-new",
  name,
  description,
  updated_at: "2026-12-19T00:00:00Z",
  latest_version_no: null,
  draft_revision: 1,
  is_owner: true,
  bookmarked: false,
  folder_id: null,
  can_write: true,
  can_manage: true,
});

async function mockApi(
  page: Page,
  opts: { databases?: () => { status?: number; body: unknown } } = {},
) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") {
      return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    }
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([
        {
          id: "w1",
          slug: WS,
          name: "Acme",
          status: "active",
          created_at: "2026-01-01T00:00:00Z",
          features: ["apps"],
          permissions: ["app:write", "app:read", "workspace:read"],
        },
      ]);
    }
    if (path === `/api/ws/${WS}/apps/capabilities`) return json({ can_create: true });
    if (path === `/api/ws/${WS}/apps` && req.method() === "GET") return json([]);
    if (path === `/api/ws/${WS}/apps` && req.method() === "POST") {
      const body = req.postDataJSON() as { name: string; description?: string; database?: string };
      return json(created(body.name, body.description ?? ""), 201);
    }
    if (path === `/api/ws/${WS}/folders/apps`) return json([]);
    if (path === `/api/ws/${WS}/databases`) {
      if (opts.databases) {
        const r = opts.databases();
        return json(r.body, r.status ?? 200);
      }
      return json([DATABASE]);
    }
    if (path === `/api/ws/${WS}/apps/a-new`) return json(created("Shipping costs", ""));
    if (path === `/api/ws/${WS}/apps/a-new/draft`) return json({ source: "", revision: 1 });
    return json([]);
  });
}

const openDialog = async (page: Page) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
  await page.goto(`/explore/${WS}/apps`);
  await page.getByRole("button", { name: "+ App" }).click();
  await expect(page.getByLabel("Name", { exact: true })).toBeVisible();
};

const appPost = (page: Page) =>
  page.waitForRequest(
    (r) => r.method() === "POST" && new URL(r.url()).pathname === `/api/ws/${WS}/apps`,
  );

test.describe("Apps Create dialog (KI-041), mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_APPS_CREATE_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  test("fills Description and Connection and sends the database name", async ({ page }) => {
    await mockApi(page);
    await openDialog(page);
    await page.getByLabel("Name", { exact: true }).fill("Shipping costs");
    await page
      .getByLabel(/Description/)
      .fill("Order shipping costs by region and month");
    await page.getByRole("combobox", { name: /Connection/ }).click();
    await page.getByRole("option", { name: "trino-demo" }).click();
    await expect(page.getByRole("combobox", { name: /Connection/ })).toContainText("trino-demo");
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/apps-create-dialog.png` });
    const posted = appPost(page);
    await page.getByRole("button", { name: "Create" }).click();
    expect((await posted).postDataJSON()).toEqual({
      name: "Shipping costs",
      description: "Order shipping costs by region and month",
      database: "trino-demo",
    });
    await expect(page).toHaveURL(new RegExp(`/explore/${WS}/apps/a-new/edit$`));
  });

  test("a name alone sends only the name", async ({ page }) => {
    await mockApi(page);
    await openDialog(page);
    await page.getByLabel("Name", { exact: true }).fill("Shipping costs");
    const posted = appPost(page);
    await page.getByRole("button", { name: "Create" }).click();
    expect((await posted).postDataJSON()).toEqual({ name: "Shipping costs" });
  });

  test("a failed Connection list shows an error with Retry, then the options", async ({ page }) => {
    let calls = 0;
    await mockApi(page, {
      databases: () =>
        ++calls === 1 ? { status: 500, body: { error: "boom" } } : { body: [DATABASE] },
    });
    await openDialog(page);
    await expect(page.getByText(/Couldn't load connections\./)).toBeVisible();
    await page.getByRole("button", { name: "Retry" }).click();
    await page.getByRole("combobox", { name: /Connection/ }).click();
    await expect(page.getByRole("option", { name: "trino-demo" })).toBeVisible();
  });

  test("an empty Connection list says there are no connections", async ({ page }) => {
    await mockApi(page, { databases: () => ({ body: [] }) });
    await openDialog(page);
    await page.getByRole("combobox", { name: /Connection/ }).click();
    await expect(page.getByRole("option", { name: "No connections" })).toBeVisible();
  });
});
