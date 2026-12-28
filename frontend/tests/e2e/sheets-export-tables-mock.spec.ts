import { expect, test, type Page } from "@playwright/test";
import { FakeObjectsServer, SOURCE, sheetDoc, table } from "../../src/components/sheets/grid/__tests__/fakeObjectsServer";
import { WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { ExportJob, ExportWarning, ObjectHeader } from "../../src/api/generated/model";

/**
 * What a download of a sheet with connected tables holds, on the screen: the File menu and the menu of the sheet's tab say it before the
 * click, the Downloads box after it, and a table has downloads of its own, also for a reader. The server's side of it is in
 * `export_tables_xlsx` and `export_tables_csv`. Opt-in: EGRET_E2E_SHEETS_EXPORT_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go
 * to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_EXPORT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const XLSX = "Its tables' rows up to the 1,000,000-row export limit, on their own sheets when long";
const CSV = "Tables in place; a long one may have only its first rows";

// The server's own sentences (`export/tables.rs`).
const NOTES: ExportWarning[] = [
  { code: "table_latest_data", message: '"Customers" has the latest data in this file: its data of when you opened the sheet, or of the last refresh, can no longer be read.', count: null },
  { code: "table_rows_not_exported", message: 'The file has the first 8 rows of "Orders". For all rows, export the sheet as Excel or download the table by itself.', count: 8 },
  { code: "table_not_exported", message: 'The rows of "Payroll" are not in this file: you do not have access to its source.', count: null },
];

async function workbook(page: Page, { writer = true, notes = NOTES } = {}) {
  const from = (name: string) => ({ ...SOURCE, table: name });
  const server = new FakeObjectsServer(sheetDoc([
    table({ size: { rows: 8, cols: 4 } }),
    table({ id: "o2", name: "Customers", anchor: { r: 14, c: 1 }, size: { rows: 4, cols: 4 }, source: from("customers") }),
    table({ id: "o3", name: "Payroll", anchor: { r: 2, c: 6 }, size: { rows: 8, cols: 2 }, source: { ...from("payroll"), schema: "hr" } }),
  ]));
  server.describes = true;
  const sent: { tab: string; body: { format: string; scope: string; session: string | null } }[] = [];
  const permissions = ["sheet:read", "sheet:export", "workspace:read", ...(writer ? ["sheet:write", "sheet:manage"] : [])];
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path.startsWith(`${WB_URL}/edit`)) return json({ error: "no", code: "not_implemented" }, 501);
    const job = (id: string, state: ExportJob["state"], format: string): ExportJob => ({
      id, state, format: format as ExportJob["format"], rows_written: state === "done" ? 1250 : 0, truncated: false, file_name: `Revenue 2026 - Plan.${format}`, bytes: null, error: null,
      ...(state === "done" ? { warnings: notes } : {}), created_at: "2026-12-28T09:00:00Z", expires_at: "2026-12-28T10:00:00Z",
    });
    const start = /\/tabs\/([^/]+)\/export$/.exec(path);
    if (start !== null) {
      sent.push({ tab: start[1]!, body: req.postDataJSON() });
      return json(job(`j-${req.postDataJSON().format}`, "running", req.postDataJSON().format), 202);
    }
    if (path.endsWith("/file")) return route.fulfill({ status: 200, headers: { "content-disposition": "attachment" }, contentType: "text/csv", body: "A,B\n" });
    const read = /\/exports\/j-(\w+)$/.exec(path);
    if (read !== null) return json(job(`j-${read[1]}`, "done", read[1]!));
    const reply = server.handle(req.method(), path, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    // Nobody on this screen may read Payroll.
    if (path.endsWith("/tabs/s1/open")) for (const h of (reply.body as { objects: ObjectHeader[] }).objects) if (h.id === "o3") Object.assign(h, { error: "source_forbidden", columns: [], data_as_of: null });
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-object-id="o2"] canvas [role="gridcell"]').filter({ hasText: /\d/ }).first()).toBeAttached({ timeout: 30_000 });
  return sent;
}
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};
const downloads = (page: Page) => page.getByRole("region", { name: "Downloads" });

test.describe("Sheets: what a download holds of the connected tables (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_EXPORT_MOCK=1");
  test.use({ viewport: { width: 1440, height: 900 } });

  for (const theme of ["light", "dark"] as const) {
    test(`the File menu says it before the click, the Downloads box after it (${theme})`, async ({ page }) => {
      await page.addInitScript(t => localStorage.setItem("egret-theme", t), theme);
      const sent = await workbook(page);
      await page.getByRole("menuitem", { name: "File", exact: true }).click();
      await expect(page.getByRole("menuitem", { name: "Export tab as Excel (.xlsx)" })).toHaveAccessibleDescription(XLSX);
      const csv = page.getByRole("menuitem", { name: "Export tab as CSV" });
      await expect(csv).toHaveAccessibleDescription(CSV);
      await shot(page, `sheets-export-tables-menu-${theme}`);
      const file = page.waitForEvent("download");
      await csv.click();
      await file;
      expect(sent).toEqual([{ tab: "s1", body: expect.objectContaining({ format: "csv", scope: "tab" }) }]);
      await expect(downloads(page).getByRole("listitem")).toHaveText([/^Missing: The rows of "Payroll"/, /^Missing: The file has the first 8 rows of "Orders"/, /^Note: "Customers" has the latest data/]);
      const box = (await downloads(page).boundingBox())!;
      expect(box.y).toBeGreaterThan(0);
      expect(box.y + box.height).toBeLessThanOrEqual(900);
      await shot(page, `sheets-export-tables-notes-${theme}`);
    });
  }

  test("a reader downloads one table from its own menu, with its own session", async ({ page }) => {
    const sent = await workbook(page, { writer: false, notes: [] });
    await page.getByRole("button", { name: "Actions for Orders" }).click();
    await expect(page.getByRole("menuitem")).toHaveText(["Download as CSV", "Download as Excel (.xlsx)"]);
    await shot(page, "sheets-export-table-reader-light");
    const file = page.waitForEvent("download");
    await page.getByRole("menuitem", { name: "Download as Excel (.xlsx)" }).click();
    await file;
    expect(sent).toEqual([{ tab: "o1", body: { format: "xlsx", scope: "tab", selection: null, session: expect.stringMatching(/\S/) } }]);
    await expect(downloads(page).getByRole("listitem")).toHaveCount(0);
  });

  test("on a phone the notes of many tables fit, and the rest comes when asked", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const many = Array.from({ length: 12 }, (_, i): ExportWarning => ({ code: "table_not_exported", message: `The rows of "Region ${i + 1}" are not in this file: you do not have access to its source.`, count: null }));
    await workbook(page, { notes: many });
    await page.getByRole("menuitem", { name: "File", exact: true }).click();
    await page.getByRole("menuitem", { name: "Export tab as CSV" }).click();
    await expect(downloads(page).getByRole("listitem")).toHaveCount(3);
    await downloads(page).getByRole("button", { name: "Show 9 more notes" }).click();
    await expect(downloads(page).getByRole("listitem")).toHaveCount(12);
    const box = (await downloads(page).boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(390);
    expect(box.y).toBeGreaterThan(400);
    await shot(page, "sheets-export-tables-notes-390");
  });
});
