import { test, expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * S5 F3b, the recovery banner on a mock API: a reload with unsent edits, control taken over meanwhile, a row insert by someone
 * else, and typing offline. Proves the UI and the wiring, not the backend. Opt-in: EGRET_E2E_SHEETS_S5_MOCK=1 with Vite on
 * EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S5_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

const ME = { id: "u1", name: "Ada" };
const LAN = { id: "u2", name: "Lan" };
const base = (over: Record<string, unknown>) => ({
  status: "free", holder: null, remaining_ms: null, idle_ms: null, handover: null, requests: [],
  can: { edit: true, take_over: false, comment: true }, rev: 3, version: 3, layout_rev: 1, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000,
  ...over,
});
const mine = () => base({ status: "held", holder: { user: ME, you: true, this_client: true }, remaining_ms: 60_000 });
const heldByLan = () => base({ status: "held", holder: { user: LAN, you: false, this_client: false }, remaining_ms: 45_000, can: { edit: true, take_over: true, comment: true } });

const KEY = `egret:sheets:unsent:u1:${WORKBOOK}`;
const set = (r: number, c: number, input: string) => ({ op: "set", tab: "t3", r, c, input });

function newServer(layoutRev = 0): FakeSheetsServer {
  const server = new FakeSheetsServer();
  server.workbook.doc.tabs!.push({ key: "t3", name: "Plan", kind: "sheet" });
  server.workbook.doc.active_tab = "t3";
  server.workbook = { ...server.workbook, layout_rev: layoutRev };
  return server;
}

/** `net.down = true` makes every call fail like a dropped connection: page.route answers before the browser goes offline. */
const net: { down: boolean; hold: Promise<void> | null } = { down: false, hold: null };

async function mockApi(page: Page, server: FakeSheetsServer, holder: "none" | "lan") {
  let started = false;
  net.down = false;
  const perms = ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    if (net.down) return route.abort("connectionfailed");
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: perms }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path === `${WB_URL}/edit/start`) {
      started = true;
      return json({ lease_id: "lease-1", renew_every_ms: 15_000, state: mine() });
    }
    if (path === `${WB_URL}/edit/release`) return route.fulfill({ status: 204 });
    if (path === `${WB_URL}/edit/renew`) return json(mine());
    if (path === `${WB_URL}/edit`) return json(started ? mine() : holder === "lan" ? heldByLan() : base({}));
    if (path.startsWith(`${WB_URL}/edit`)) return json(mine());
    if (net.hold !== null && path.endsWith("/cells")) await net.hold;
    const reply = server.handle(req.method(), `${path}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}

async function open(page: Page, theme: "light" | "dark", kept?: { baseRev: number; ops: unknown[] }, opts: { storageFails?: boolean } = {}) {
  await page.addInitScript(
    ([t, key, copy, fails]) => {
      localStorage.setItem("egret-theme", t as string);
      // Seeded once per tab: a reload in the same tab finds what the page itself kept, not the seed again.
      if (copy !== null && sessionStorage.getItem("seeded") === null) {
        sessionStorage.setItem(key as string, copy as string);
        sessionStorage.setItem("seeded", "1");
      }
      if (fails) Storage.prototype.setItem = function () { throw new DOMException("full", "QuotaExceededError"); };
    },
    [theme, KEY, kept === undefined ? null : JSON.stringify({ ...kept, tabNames: ["Orders", "Plan"] }), opts.storageFails === true] as const,
  );
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
}
const list = (page: Page) => page.getByRole("region", { name: "Unsaved changes" });
const shot = async (page: Page, file: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/s5-f3b-${file}.png` });
};

async function typeCells(page: Page, values: string[]) {
  const box = (await page.locator('[data-name="sheet-tab-grid"] canvas').first().boundingBox())!;
  await page.mouse.click(box.x + 120, box.y + 70);
  for (const v of values) {
    await page.keyboard.type(v);
    await page.keyboard.press("Enter");
  }
}

test.describe("S5 F3b recovery banner, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S5_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(90_000);

  for (const [theme, size] of [["light", { width: 1280, height: 720 }], ["dark", { width: 1280, height: 720 }], ["light", { width: 390, height: 800 }]] as const) {
    const tag = `${theme}-${size.width}`;

    test(`reload with unsent edits: the list, Reapply sends it once, ${tag}`, async ({ page }) => {
      await page.setViewportSize(size);
      const server = newServer(0);
      await mockApi(page, server, "none");
      await open(page, theme, { baseRev: 3, ops: [set(0, 0, "Xin chào"), set(1, 0, "=1+1")] });
      await expect(list(page)).toContainText("2 unsaved changes");
      await expect(list(page)).toContainText("Xin chào");
      await expect(list(page).getByRole("button", { name: "Reapply" })).toBeVisible();
      await shot(page, `list-reapply-${tag}`);
      await list(page).getByRole("button", { name: "Discard" }).click();
      await expect(page.getByRole("alertdialog")).toContainText("Discard 2 unsaved changes?");
      await shot(page, `discard-asks-${tag}`);
      await page.getByRole("button", { name: "Keep them" }).click();
      await list(page).getByRole("button", { name: "Reapply" }).click();
      await expect(list(page)).toHaveCount(0);
      await expect.poll(() => server.sheetOps.length).toBe(1);
      expect(server.sheetOps[0]!.body.ops).toEqual([set(0, 0, "Xin chào"), set(1, 0, "=1+1")]);
      await expect.poll(() => page.evaluate((k) => sessionStorage.getItem(k), KEY)).toBeNull();
    });

    test(`someone inserted a row: list and Copy all only, ${tag}`, async ({ page }) => {
      await page.setViewportSize(size);
      const server = newServer(7);
      await mockApi(page, server, "none");
      await open(page, theme, { baseRev: 5, ops: [set(6, 1, "B7 text")] });
      await expect(list(page)).toContainText("B7 text");
      await expect(list(page)).toContainText("Rows, columns, tabs or objects changed");
      await expect(list(page).getByRole("button", { name: "Reapply" })).toHaveCount(0);
      await expect(list(page).getByRole("button", { name: "Copy all" })).toBeVisible();
      await shot(page, `no-reapply-${tag}`);
      expect(server.sheetOps).toHaveLength(0);
    });

    test(`taken over meanwhile: no Reapply while Lan holds control, ${tag}`, async ({ page }) => {
      await page.setViewportSize(size);
      const server = newServer(0);
      await mockApi(page, server, "lan");
      await open(page, theme, { baseRev: 3, ops: [set(0, 0, "mine")] });
      await expect(list(page)).toContainText("mine");
      await expect(list(page).getByRole("button", { name: "Reapply" })).toHaveCount(0);
      await expect(list(page).getByRole("button", { name: "Copy all" })).toBeVisible();
      await shot(page, `taken-over-${tag}`);
      expect(server.sheetOps).toHaveLength(0);
    });

    test(`the browser cannot keep edits: the person is told and typing goes on, ${tag}`, async ({ page }) => {
      await page.setViewportSize(size);
      const server = newServer(0);
      await mockApi(page, server, "none");
      // The write waits, so the notice (shown while edits wait to be sent) is on screen for the screenshot.
      let release: () => void = () => {};
      net.hold = new Promise<void>((resolve) => (release = resolve));
      await open(page, theme, undefined, { storageFails: true });
      await typeCells(page, ["5"]);
      await expect(page.getByRole("status").filter({ hasText: "not kept" })).toBeVisible({ timeout: 20_000 });
      await shot(page, `not-kept-${tag}`);
      release();
      await expect.poll(() => server.sheetOps.length, { timeout: 20_000 }).toBeGreaterThan(0);
    });
  }

  test("offline, typed, online again after a reload: the list holds every typed value", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    const server = newServer(0);
    await mockApi(page, server, "none");
    await open(page, "light");
    await typeCells(page, ["1"]);
    await expect.poll(() => server.sheetOps.length, { timeout: 20_000 }).toBe(1);
    net.down = true;
    await typeCells(page, ["a1", "b2", "c3"]);
    await expect(page.getByText(/connection|offline|could not save|not saved/i).first()).toBeVisible({ timeout: 30_000 });
    net.down = false;
    await page.reload();
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
    await expect(list(page)).toContainText("3 unsaved changes", { timeout: 20_000 });
    for (const v of ["a1", "b2", "c3"]) await expect(list(page)).toContainText(v);
    await shot(page, "offline-list");
  });
});
