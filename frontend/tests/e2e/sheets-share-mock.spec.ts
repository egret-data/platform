import { test, expect, type Page, type Route } from "@playwright/test";

/**
 * The workbook screen's Share button (KI-462) on an in-memory mock of the Sheets and share APIs: open, Share, add a person, and the
 * list shows them. The mock stands for the server's answers only; it proves the screen, not the permission check behind it.
 * Opt-in: EGRET_E2E_SHEETS_SHARE_MOCK=1 with Vite on EGRET_E2E_BASE_URL. EGRET_E2E_SHOTS_DIR=<dir> also writes the docs picture.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_SHARE_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS_DIR;
const WS = "acme";
const WB = "wb1";
const SHEETS = `/api/v1/ws/${WS}/sheets`;
const GRANTS = `/api/ws/${WS}/objects/sheet/${WB}/grants`;
const AS_OF = "2026-12-26T01:00:00Z";

const COLUMNS = [
  { id: "region", title: "Region", type: "s", key: false },
  { id: "amount", title: "Amount", type: "n", key: false },
].map((c) => ({ ...c, masked: false, calc: false, formula: null, error: null }));
const ROWS = [["EMEA", "100"], ["AMER", "50"], ["APAC", "75"]].map(([r, a]) => [{ t: "s", v: r }, { t: "n", v: a }]);
const DOC = {
  schema: 1, active_tab: "t1",
  tabs: [{ key: "t1", name: "Orders", kind: "data", source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" } }],
};

const EDIT_STATE = {
  status: "free", holder: null, remaining_ms: null, idle_ms: null, handover: null, requests: [],
  can: { edit: true, take_over: false, comment: true }, rev: 3, version: 3, layout_rev: 1, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000,
};

interface Grant { id: string; principal_type: string; principal_id: string; principal_name: string | null; role: string; effect: string; expires_at: string | null }
interface State { permissions: string[]; grants: Grant[]; puts: unknown[]; lists: number; errors: string[]; unmocked: string[] }

const grant = (n: number, type: string, name: string, role: string): Grant => ({
  id: `g${n}`, principal_type: type, principal_id: `00000000-0000-0000-0000-00000000000${n}`, principal_name: name, role, effect: "allow", expires_at: null,
});
const newState = (permissions: string[]): State => ({ permissions, grants: [grant(1, "group", "finance-analysts", "ws_viewer")], puts: [], lists: 0, errors: [], unmocked: [] });

async function openWorkbook(page: Page, st: State) {
  page.on("pageerror", (e) => st.errors.push(e.message));
  await page.route((u) => u.pathname.startsWith("/api/"), async (route: Route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const call = `${req.method()} ${path}`;
    const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
      route.fulfill({ status, contentType: "application/json", headers, body: JSON.stringify(body) });

    if (path === "/api/auth/me") return json({ user_id: "u1", email: "ada@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets", "dashboards", "charts", "datasets"], permissions: st.permissions }]);
    }
    if (path === `${SHEETS}/settings`) return json({ max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, viz_max_rows: 10000 });
    if (path === `${SHEETS}/functions`) return json([]);
    if (call === `GET ${SHEETS}/${WB}`) {
      return json({ id: WB, name: "Revenue", folder_id: null, created_by: "u1", created_at: "2026-12-01T08:00:00Z", updated_at: AS_OF, version: 3, deleted_at: null, doc: DOC }, 200, { etag: '"3"' });
    }
    if (call === `POST ${SHEETS}/${WB}/tabs/t1/open`) return json({ kind: "data", session: "sess-1", columns: COLUMNS, data_as_of: AS_OF, pinned: true, warnings: [] });
    if (call === `POST ${SHEETS}/${WB}/tabs/t1/window`) return json({ offset: 0, rows: ROWS, total: 3, total_exact: true, session: "sess-1", data_as_of: AS_OF });
    if (call === `POST ${SHEETS}/${WB}/tabs/t1/count`) return json({ total: 3, exact: true });
    if (call === `GET ${SHEETS}/${WB}/refresh`) {
      return json({ mode: "on_open", schedule: null, enabled: false, owner_id: null, point_at: null, next_run_at: null, status: null, can_edit_schedule: true });
    }
    // No live stream, so the screen polls the edit state; the person may comment, which puts Comments beside Share.
    if (call === `GET ${SHEETS}/${WB}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path.startsWith(`${SHEETS}/${WB}/edit`)) return json(EDIT_STATE);
    if (call === `GET ${SHEETS}/${WB}/tables/t1/row-key`) return json({ columns: [] });
    if (call === `GET ${SHEETS}/${WB}/comments`) return json({ threads: [], next: null, open_count: 0 });
    if (call === "GET /api/control-plane/principals") return json([{ name: "carla@example.com", label: "carla@example.com", kind: "user" }]);
    if (call === `GET ${GRANTS}`) {
      st.lists += 1;
      return json(st.grants);
    }
    if (call === `PUT ${GRANTS}`) {
      const body = req.postDataJSON() as { principal_type: string; principal_id: string; role: string };
      st.puts.push(body);
      const added = grant(st.grants.length + 1, body.principal_type, body.principal_id, body.role);
      st.grants = [...st.grants, added];
      return json({ ...added, principal_name: null });
    }
    st.unmocked.push(call);
    return json([]);
  });
  await page.goto(`/explore/${WS}/sheets/${WB}`);
  await expect(page.getByText("Data as of 2026-12-26 01:00 UTC")).toBeVisible({ timeout: 120_000 });
}

test.describe("Sheets share, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_SHARE_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(180_000);
  test.use({ actionTimeout: 15_000, deviceScaleFactor: 2, viewport: { width: 1440, height: 900 } });

  test("Share, add a person as Editor, and the list shows them", async ({ page }) => {
    const st = newState(["sheet:read", "sheet:write", "sheet:manage"]);
    await openWorkbook(page, st);
    const share = page.getByRole("button", { name: "Share", exact: true });

    // At the right end of the workbook's top row, level with its name, and still on screen on a phone.
    const row = (await page.locator('[data-name="shell-bars"]').boundingBox())!;
    const name = (await page.getByRole("textbox", { name: "Workbook name" }).boundingBox())!;
    const box = (await share.boundingBox())!;
    expect(Math.abs(box.x + box.width - (row.x + row.width))).toBeLessThan(2);
    expect(Math.abs(box.y + box.height / 2 - (name.y + name.height / 2))).toBeLessThan(2);
    // Beside Comments, on the same line and not over it.
    const comments = page.getByRole("button", { name: "Comments, 0 open" });
    for (const [width, height] of [[1280, 800], [390, 844]] as const) {
      await page.setViewportSize({ width, height });
      await expect(share).toBeInViewport({ ratio: 1 });
      await expect(comments).toBeInViewport({ ratio: 1 });
      const [s, c] = [(await share.boundingBox())!, (await comments.boundingBox())!];
      expect(c.x + c.width).toBeLessThanOrEqual(s.x);
      expect(Math.abs(c.y + c.height / 2 - (s.y + s.height / 2))).toBeLessThan(2);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
      if (SHOTS !== undefined) await page.screenshot({ path: `${SHOTS}/check-share-row-${width}.png` });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    expect(st.lists).toBe(0);

    await share.click();
    const dialog = page.getByRole("dialog", { name: 'Share "Revenue"' });
    await expect(dialog.getByRole("combobox", { name: "Role for finance-analysts" })).toHaveText("Viewer");
    await dialog.getByRole("textbox", { name: "User email" }).fill("carla");
    await dialog.getByRole("button", { name: "carla@example.com" }).click();
    await dialog.getByRole("combobox", { name: "Role", exact: true }).click();
    await page.getByRole("option", { name: "Editor" }).click();
    await dialog.getByRole("button", { name: "Add", exact: true }).click();

    await expect(dialog.getByRole("combobox", { name: "Role for carla@example.com" })).toHaveText("Editor");
    expect(st.puts).toEqual([{ principal_type: "user", principal_id: "carla@example.com", role: "ws_editor", effect: "allow" }]);
    expect(st.lists).toBe(2);
    expect(await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
    if (SHOTS !== undefined) {
      await page.evaluate(() => document.fonts.ready);
      await page.mouse.move(0, 0);
      await dialog.screenshot({ path: `${SHOTS}/sheets-share-dialog-light.png`, animations: "disabled" });
      await page.screenshot({ path: `${SHOTS}/check-share-page.png` });
    }
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(share).toBeFocused();
    expect(st.errors).toEqual([]);
    expect(st.unmocked).toEqual([]);
  });

  test("an editor without sheet:manage has no Share, on a workbook they created", async ({ page }) => {
    const st = newState(["sheet:read", "sheet:write"]);
    await openWorkbook(page, st);
    await expect(page.getByRole("textbox", { name: "Workbook name" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Share", exact: true })).toHaveCount(0);
    expect(st.lists).toBe(0);
    expect(st.errors).toEqual([]);
  });

  for (const scheme of ["light", "dark"] as const) {
    test(`the workbook's name is plain text until it is edited (${scheme})`, async ({ page }) => {
      const st = newState(["sheet:read", "sheet:write", "sheet:manage", "query:run"]);
      await page.addInitScript((t) => { localStorage.setItem("theme", t); localStorage.setItem("egret-theme", t); }, scheme);
      await page.emulateMedia({ colorScheme: scheme });
      await openWorkbook(page, st);
      const name = page.getByRole("textbox", { name: "Workbook name" });
      const row = page.locator('[data-name="title-row"]');
      const look = () => name.evaluate((el) => { const c = getComputedStyle(el); return { border: c.borderTopColor, back: c.backgroundColor, shadow: c.boxShadow }; });
      const clear = "rgba(0, 0, 0, 0)";
      const shot = async (state: string) => { if (SHOTS !== undefined) await row.screenshot({ path: `${SHOTS}/title-${state}-${scheme}.png` }); };

      expect(await look()).toMatchObject({ border: clear, back: clear });
      // The field is as wide as its text: what follows stands beside the name, also after it grew.
      const gap = async () => {
        const [n, s] = [(await name.boundingBox())!, (await row.getByRole("status").boundingBox())!];
        return s.x - (n.x + n.width);
      };
      const width = (await name.boundingBox())!.width;
      expect(width).toBeLessThan(120);
      expect(await gap()).toBeLessThan(12);
      await shot("rest");
      await name.hover();
      await expect.poll(async () => (await look()).back).not.toBe(clear);
      await shot("hover");

      await name.click();
      expect((await look()).border).not.toBe(clear);
      await page.keyboard.press("End");
      await page.keyboard.type(" plan for 2027");
      await expect(name).toHaveValue("Revenue plan for 2027");
      expect((await name.boundingBox())!.width).toBeGreaterThan(width + 60);
      expect(await name.evaluate((el: HTMLInputElement) => el.scrollWidth <= el.clientWidth)).toBe(true);
      expect(await gap()).toBeLessThan(12);
      await shot("edit");
      await page.keyboard.press("Escape");
      await expect(name).toHaveValue("Revenue");
      await expect(name).not.toBeFocused();

      // A very long name is cut, and the page does not scroll sideways on a phone.
      await name.fill("A very long name ".repeat(12));
      await page.keyboard.press("Enter");
      for (const width of [1280, 390]) {
        await page.setViewportSize({ width, height: 844 });
        const box = (await name.boundingBox())!;
        expect(box.x + box.width).toBeLessThanOrEqual(width);
        // On the line of the workbook's icon.
        const icon = (await row.locator("svg").first().boundingBox())!;
        expect(Math.abs(icon.y + icon.height / 2 - (box.y + box.height / 2))).toBeLessThan(2);
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
        await shot(`long-${width}`);
      }
      expect(st.errors).toEqual([]);
    });
  }
});
