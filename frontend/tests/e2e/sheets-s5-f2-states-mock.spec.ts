import { test, expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * The S5 control-bar states a real server cannot be made to show (the notice, "Getting the latest changes", handing control
 * over, the take-over dialog, the focus ring), in light and dark. Mock API: proves the UI, not the backend; the lease the
 * real server serves is in sheets-s5-lease-real.spec.ts. Opt-in: EGRET_E2E_SHEETS_S5_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 * Screenshots go to EGRET_E2E_SHOTS, never into the repo.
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
const mine = (over: Record<string, unknown> = {}) => base({ status: "held", holder: { user: ME, you: true, this_client: true }, remaining_ms: 60_000, ...over });
const heldByLan = (can: Record<string, boolean>) => base({ status: "held", holder: { user: LAN, you: false, this_client: false }, remaining_ms: 45_000, can });

interface Knobs {
  /** `start` answers this status instead of a grant. */
  startStatus?: number;
  /** The grant's state is ahead of the screen, and the workbook read that follows waits for `openGate`. */
  syncAhead?: boolean;
  /** Once started, the poll says Lan is waiting for control, and `release` waits for `openGate`. */
  handover?: boolean;
  role: "editor" | "owner";
}

async function mockApi(page: Page, server: FakeSheetsServer, knobs: Knobs) {
  let started = false;
  let gate: () => void = () => {};
  const gated = new Promise<void>((resolve) => (gate = resolve));
  const perms = ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: perms }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    const heldNow = mine(knobs.handover ? { handover: { to: LAN, this_client: false, reason: "request", ready: false, remaining_ms: 8000 } } : {});
    if (path === `${WB_URL}/edit/start`) {
      if (knobs.startStatus !== undefined) return json({ error: "You cannot edit this workbook.", code: "forbidden" }, knobs.startStatus);
      started = true;
      return json({ lease_id: "lease-1", renew_every_ms: 15_000, state: knobs.syncAhead ? mine({ rev: 99, version: 99 }) : mine() });
    }
    if (path === `${WB_URL}/edit/release`) {
      if (knobs.handover) await gated;
      return route.fulfill({ status: 204 });
    }
    if (path === `${WB_URL}/edit/renew`) return json(heldNow);
    if (path === `${WB_URL}/edit`) return json(started ? heldNow : knobs.role === "owner" ? heldByLan({ edit: true, take_over: true, comment: true }) : base({}));
    if (path.startsWith(`${WB_URL}/edit`)) return json(heldNow);
    if (started && knobs.syncAhead && req.method() === "GET" && path === WB_URL) await gated;
    const reply = server.handle(req.method(), `${path}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  return { openGate: gate };
}

async function open(page: Page, theme: "light" | "dark") {
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  const name = page.getByRole("textbox", { name: "Workbook name" });
  await expect(name).toBeVisible();
  await expect(page.locator("canvas").first()).toBeVisible();
  return name;
}
const typeIn = async (name: ReturnType<Page["getByRole"]>) => {
  await name.click();
  await name.press("End");
  await name.pressSequentially(" 2027");
};
const shot = async (page: Page, file: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/s5-state-${file}.png` });
};

test.describe("S5 control-bar states, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S5_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(60_000);

  for (const theme of ["light", "dark"] as const) {
    test(`notice: the server refuses to start editing, ${theme}`, async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 720 });
      await mockApi(page, new FakeSheetsServer(), { role: "editor", startStatus: 403 });
      const name = await open(page, theme);
      await typeIn(name);
      const bar = page.locator('[data-name="edit-bar"]');
      await expect(bar.getByRole("alert")).toBeVisible({ timeout: 20_000 });
      await expect(bar.getByRole("button", { name: "Dismiss" })).toBeVisible();
      await shot(page, `notice-${theme}`);
    });

    test(`syncing: control is granted ahead of the screen, ${theme}`, async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 720 });
      const server = new FakeSheetsServer();
      // The sheet tab is the open one from the start: switching to it would save the document first, and a grant that finds the document unsaved does not reload.
      server.workbook.doc.tabs!.push({ key: "t3", name: "Plan", kind: "sheet" });
      server.workbook.doc.active_tab = "t3";
      const { openGate } = await mockApi(page, server, { role: "editor", syncAhead: true });
      await open(page, theme);
      await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
      // A cell edit, not the title: the document is saved, so the grant that is ahead of the screen is followed by a read.
      const grid = page.locator('[data-name="sheet-tab-grid"] canvas').first();
      const box = (await grid.boundingBox())!;
      await page.mouse.click(box.x + 120, box.y + 70);
      await page.keyboard.type("5");
      await page.keyboard.press("Enter");
      const bar = page.locator('[data-name="edit-bar"]');
      await expect(bar).toContainText("Getting the latest changes", { timeout: 20_000 });
      await expect(bar.getByRole("button", { name: "Done editing" })).toHaveCount(0);
      await shot(page, `syncing-${theme}`);
      openGate();
      await expect(bar).toContainText("You are editing", { timeout: 20_000 });
    });

    test(`hand-over: Lan is waiting and this tab saves before giving control, ${theme}`, async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 720 });
      const { openGate } = await mockApi(page, new FakeSheetsServer(), { role: "editor", handover: true });
      const name = await open(page, theme);
      await typeIn(name);
      const bar = page.locator('[data-name="edit-bar"]');
      await expect(bar).toContainText("Handing control to Lan", { timeout: 30_000 });
      await expect(bar.getByRole("button", { name: "Done editing" })).toHaveCount(0);
      await shot(page, `handover-${theme}`);
      openGate();
    });

    test(`take-over dialog and focus ring, ${theme}`, async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 720 });
      await mockApi(page, new FakeSheetsServer(), { role: "owner" });
      await open(page, theme);
      const bar = page.locator('[data-name="edit-bar"]');
      const take = bar.getByRole("button", { name: "Take over" });
      await expect(take).toBeVisible();
      // The focus ring shows for the keyboard: a key press first, then the button takes focus.
      await page.keyboard.press("Tab");
      await take.focus();
      await expect(take).toBeFocused();
      await shot(page, `focus-ring-${theme}`);
      await take.click();
      const dialog = page.getByRole("alertdialog");
      await expect(dialog).toContainText("Take over from Lan?");
      await shot(page, `takeover-dialog-${theme}`);
      await dialog.getByRole("button", { name: "Cancel" }).click();
      await expect(dialog).toHaveCount(0);
    });
  }
});
