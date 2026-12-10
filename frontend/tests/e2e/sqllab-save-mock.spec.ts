import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * KI-080 in a real browser, against an in-memory mock of the SQL Lab API: a tab opened from a saved query
 * has **Save** (overwrites it) next to **Save as new**. Proves the UI and the PUT body, not the backend.
 * Opt-in: EGRET_E2E_SQLLAB_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SQLLAB_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/sqllab-save-shots";
const WS = "acme";

type Saved = { id: string; database_id: string; name: string; sql: string; description: string; created_by: null; folder_id: null; updated_at: string };

async function mockApi(page: Page, saved: Saved[], puts: unknown[]) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sql_lab"], permissions: ["saved_query:read", "saved_query:manage"] }]);
    }
    if (path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "trino-local", engine: "trino", kind: "trino" }]);
    const m = path.match(new RegExp(`^/api/ws/${WS}/sqllab/queries(?:/([^/]+))?$`));
    if (m && !m[1] && req.method() === "GET") return json(saved);
    if (m?.[1] && req.method() === "PUT") {
      const body = JSON.parse(req.postData() ?? "{}");
      puts.push({ id: m[1], ...body });
      const row = saved.find((q) => q.id === m[1])!;
      Object.assign(row, body, { updated_at: new Date().toISOString() });
      return json(row);
    }
    if (m && !m[1] && req.method() === "POST") {
      const body = JSON.parse(req.postData() ?? "{}");
      const row = { id: `new${saved.length}`, created_by: null, folder_id: null, updated_at: new Date().toISOString(), ...body };
      saved.push(row);
      return json(row, 201);
    }
    if (path.includes("/sqllab/")) return json([]);
    return json({ error: "not mocked" }, 404);
  });
}

test.describe("SQL Lab Save overwrites a saved query (KI-080), mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SQLLAB_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(90_000);
  mkdirSync(SHOTS, { recursive: true });

  test("Save puts the new SQL on the opened query; Save as new creates another", async ({ page }) => {
    const saved: Saved[] = [{ id: "q1", database_id: "db1", name: "Monthly revenue", sql: "SELECT month, sum(amount) FROM orders GROUP BY 1", description: "Revenue by month", created_by: null, folder_id: null, updated_at: "2026-12-01T09:00:00Z" }];
    const puts: unknown[] = [];
    await mockApi(page, saved, puts);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript((t) => localStorage.setItem("egret-theme", t), "light");
    await page.goto(`/explore/${WS}/sql-lab`);

    // A fresh tab has one Save, which creates.
    await expect(page.getByRole("button", { name: "Save", exact: true })).toBeVisible();
    await expect(page.getByRole("button", { name: "Save as new" })).toHaveCount(0);

    await page.getByRole("tab", { name: "Saved" }).click();
    await page.getByText("Monthly revenue").first().click();
    await expect(page.getByRole("button", { name: "Save as new" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Save", exact: true })).toBeVisible();
    await expect(page.locator(".monaco-editor:visible .view-line").first()).toContainText("SELECT month");
    await page.screenshot({ path: `${SHOTS}/sqllab-save-and-save-as-new.png` });

    // Edit the SQL in the editor, then Save.
    await page.locator(".monaco-editor:visible, .cm-editor:visible").first().click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("SELECT 42 AS answer");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await page.screenshot({ path: `${SHOTS}/sqllab-overwrite-confirm.png` });
    await page.getByRole("button", { name: "Overwrite", exact: true }).click();
    await expect(page.getByText("Saved “Monthly revenue”")).toBeVisible();
    expect(puts).toHaveLength(1);
    expect(puts[0]).toMatchObject({ id: "q1", name: "Monthly revenue", description: "Revenue by month", database_id: "db1" });
    expect((puts[0] as { sql: string }).sql).toContain("42");
    expect(saved).toHaveLength(1);

    // Save as new makes a second query and leaves the first alone.
    await page.getByRole("button", { name: "Save as new" }).click();
    await page.screenshot({ path: `${SHOTS}/sqllab-save-as-new-dialog.png` });
    await page.getByLabel("Name").fill("Answer");
    await page.getByRole("dialog").getByRole("button", { name: "Save" }).click();
    await expect.poll(() => saved.length).toBe(2);
    expect(saved[0].name).toBe("Monthly revenue");
    expect(puts).toHaveLength(1);
  });
});
