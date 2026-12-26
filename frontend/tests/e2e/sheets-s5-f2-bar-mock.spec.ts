import { test, expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * The S5 control bar under the workbook title, per role, in a real browser against the in-memory sheets server
 * with the lease routes mocked here. Proves the UI, not the backend (the real lease routes are 501 until B2).
 * Opt-in: EGRET_E2E_SHEETS_S5_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S5_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

const ME = { id: "u1", name: "Ada" };
const LAN = { id: "u2", name: "Lan" };
type Role = "reader" | "editor" | "owner" | "holder";

function state(over: Record<string, unknown>) {
  return {
    status: "free", holder: null, remaining_ms: null, idle_ms: null, handover: null, requests: [],
    can: { edit: true, take_over: false, comment: true }, rev: 3, version: 3, layout_rev: 1, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000,
    ...over,
  };
}
const heldByLan = (can: Record<string, boolean>) =>
  state({ status: "held", holder: { user: LAN, you: false, this_client: false }, remaining_ms: 45_000, can });

async function mockApi(page: Page, server: FakeSheetsServer, role: Role) {
  const perms = role === "reader" ? ["sheet:read", "workspace:read"] : ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"];
  let started = false;
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: perms }]);
    }
    const rest = path;
    // A stream that answers 429 makes the screen poll `GET …/edit`, which this mock answers per role.
    if (rest === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    const mine = state({
      status: "held", holder: { user: ME, you: true, this_client: true }, remaining_ms: 60_000,
      requests: [{ id: "r1", user: LAN, expires_in_ms: 50_000, can_start: false }],
    });
    if (rest === `${WB_URL}/edit/start`) {
      started = true;
      return json({ lease_id: "lease-1", renew_every_ms: 15_000, state: mine });
    }
    if (rest === `${WB_URL}/edit`) {
      if (started) return json(mine);
      return json(
        role === "holder" ? state({}) :
        role === "reader" ? heldByLan({ edit: false, take_over: false, comment: true }) :
        role === "owner" ? heldByLan({ edit: true, take_over: true, comment: true }) :
        heldByLan({ edit: true, take_over: false, comment: true }),
      );
    }
    if (rest.startsWith(`${WB_URL}/edit`)) return json(started ? mine : state({}));
    const reply = server.handle(req.method(), `${rest}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}

const EXPECT: Record<Role, { text: string; buttons: string[] }> = {
  reader: { text: "Lan is editing", buttons: [] },
  editor: { text: "Lan is editing", buttons: ["Ask to edit"] },
  owner: { text: "Lan is editing", buttons: ["Take over"] },
  holder: { text: "You are editing", buttons: ["Done editing"] },
};

test.describe("S5 control bar, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S5_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 390] as const) {
      for (const role of ["reader", "editor", "owner", "holder"] as const) {
        test(`${role}, ${theme}, ${width}px`, async ({ browser }) => {
          const context = await browser.newContext({ viewport: { width, height: width === 390 ? 800 : 720 } });
          const page = await context.newPage();
          const server = new FakeSheetsServer();
          await mockApi(page, server, role);
          await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
          await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
          const name = page.getByRole("textbox", { name: "Workbook name" });
          await expect(page.locator('[data-name="sheet-grid"] canvas, canvas').first()).toBeVisible();
          if (role === "holder") {
            await expect(name).toBeVisible();
            await name.click();
            await name.press("End");
            await name.pressSequentially(" 2027");
            await expect(page.getByRole("button", { name: "Give control" })).toBeVisible();
          }
          const bar = page.locator('[data-name="edit-bar"]');
          await expect(bar).toContainText(EXPECT[role].text);
          for (const button of EXPECT[role].buttons) await expect(bar.getByRole("button", { name: button })).toBeVisible();
          if (role !== "holder") await expect(bar.getByRole("button")).toHaveCount(EXPECT[role].buttons.length);
          if (SHOTS) await page.screenshot({ path: `${SHOTS}/s5-bar-${role}-${theme}-${width}.png` });
          await context.close();
        });
      }
    }
  }

  // The sentence for a change that was refused because another person holds control (screenshots for the docs).
  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 390] as const) {
      test(`editor types while Lan holds control: the status says it was not saved, ${theme}, ${width}px`, async ({ browser }) => {
        const context = await browser.newContext({ viewport: { width, height: width === 390 ? 800 : 720 } });
        const page = await context.newPage();
        const server = new FakeSheetsServer();
        await mockApi(page, server, "editor");
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
        const name = page.getByRole("textbox", { name: "Workbook name" });
        await expect(name).toBeVisible();
        await name.click();
        await name.press("End");
        await name.pressSequentially(" 2027");
        await expect(page.getByRole("status").filter({ hasText: "Someone else is editing, so this change was not saved." })).toBeVisible({ timeout: 20_000 });
        await expect(name).toHaveValue(/2027$/);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/s5-not-saved-${theme}-${width}.png` });
        await context.close();
      });
    }
  }
});
