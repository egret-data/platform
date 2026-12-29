import { expect, test, type Page } from "@playwright/test";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { WorkbookDoc } from "../../src/api/generated/model";

/**
 * T15 people on the sheet, over a mocked API and a mocked SSE stream (the server does not send presence until T10):
 * two people's cursors and name tags (solid viewing, dashed editing), the list and click-to-cell, this person's other
 * tab, sheet-tab dots, 390 px avatars only, light and dark, and the off setting changing nothing and sending no
 * presence request. Opt-in: EGRET_E2E_SHEETS_COEDIT_PRESENCE_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 * Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_COEDIT_PRESENCE_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

const LAN = { id: "u2", name: "Lan" };
const MINH = { id: "u3", name: "Minh" };

const SNAPSHOT = {
  rows: 30,
  cols: 10,
  cells: [
    { r: 0, c: 0, i: "Region", v: { t: "s", v: "Region" }, f: null, s: 0 },
    { r: 0, c: 1, i: "Revenue", v: { t: "s", v: "Revenue" }, f: null, s: 0 },
    { r: 0, c: 2, i: "Orders", v: { t: "s", v: "Orders" }, f: null, s: 0 },
    { r: 1, c: 0, i: "North", v: { t: "s", v: "North" }, f: null, s: 0 },
    { r: 1, c: 1, i: "1200", v: { t: "n", v: "1200" }, f: null, s: 0 },
    { r: 1, c: 2, i: "24", v: { t: "n", v: "24" }, f: null, s: 0 },
    { r: 2, c: 0, i: "South", v: { t: "s", v: "South" }, f: null, s: 0 },
    { r: 2, c: 1, i: "980", v: { t: "n", v: "980" }, f: null, s: 0 },
    { r: 2, c: 2, i: "18", v: { t: "n", v: "18" }, f: null, s: 0 },
    { r: 3, c: 0, i: "East", v: { t: "s", v: "East" }, f: null, s: 0 },
    { r: 3, c: 1, i: "760", v: { t: "n", v: "760" }, f: null, s: 0 },
    { r: 3, c: 2, i: "14", v: { t: "n", v: "14" }, f: null, s: 0 },
    { r: 4, c: 0, i: "West", v: { t: "s", v: "West" }, f: null, s: 0 },
    { r: 4, c: 1, i: "640", v: { t: "n", v: "640" }, f: null, s: 0 },
    { r: 4, c: 2, i: "11", v: { t: "n", v: "11" }, f: null, s: 0 },
    { r: 5, c: 0, i: "Central", v: { t: "s", v: "Central" }, f: null, s: 0 },
    { r: 5, c: 1, i: "510", v: { t: "n", v: "510" }, f: null, s: 0 },
    { r: 5, c: 2, i: "9", v: { t: "n", v: "9" }, f: null, s: 0 },
  ],
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  truncated: false,
  merges: [],
};

function workbookDoc(): WorkbookDoc {
  return {
    schema: 2,
    active_tab: "s1",
    tabs: [
      { key: "s1", name: "Plan", kind: "sheet" },
      { key: "s2", name: "Budget", kind: "sheet" },
    ],
  };
}

function makeServer(): FakeSheetsServer {
  const server = new FakeSheetsServer();
  server.workbook = { ...server.workbook, name: "Revenue 2026", doc: workbookDoc() };
  server.sheetSnapshot = SNAPSHOT;
  return server;
}

function editState(server: FakeSheetsServer, coedit: boolean) {
  return {
    ...(coedit ? { mode: "coedit" as const } : {}),
    status: "free",
    holder: null,
    remaining_ms: null,
    idle_ms: null,
    handover: null,
    requests: [],
    can: { edit: true, take_over: false, comment: false },
    rev: server.rev,
    version: server.workbook.version,
    layout_rev: 0,
    doc_rev: 0,
    refresh_point_at: null,
    refresh_min_ms: 250,
  };
}

const frame = (event: string, data: unknown) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;

const lanEvent = (over: Record<string, unknown> = {}) => ({
  client: "c-lan",
  user: LAN,
  color: 2,
  tab: "s1",
  sel: { r0: 1, c0: 1, r1: 1, c1: 1 },
  object: null,
  editing: false,
  left: false,
  ...over,
});
const minhEvent = (over: Record<string, unknown> = {}) => ({
  client: "c-minh",
  user: MINH,
  color: 5,
  tab: "s1",
  sel: { r0: 3, c0: 3, r1: 3, c1: 3 },
  object: null,
  editing: true,
  left: false,
  ...over,
});
/** A second browser tab of the signed-in person (u1): shown as "You, another tab". */
const ownOtherTab = (over: Record<string, unknown> = {}) => ({
  client: "c-ada2",
  user: { id: "u1", name: "Ada" },
  color: 0,
  tab: "s1",
  sel: { r0: 5, c0: 2, r1: 5, c1: 2 },
  object: null,
  editing: false,
  left: false,
  ...over,
});

interface StreamHandle {
  opened: () => number;
  push: (frames: string[]) => void;
}

async function installMockStream(page: Page) {
  await page.addInitScript(() => {
    const holder = window as unknown as { __egretPresenceStream?: { opened: number; push: (frames: string[]) => void } };
    const original = window.fetch.bind(window);
    const encoder = new TextEncoder();
    const controllers = new Set<ReadableStreamDefaultController<Uint8Array>>();
    const handle = {
      opened: 0,
      push(frames: string[]) {
        for (const controller of controllers) {
          for (const f of frames) controller.enqueue(encoder.encode(f));
        }
      },
    };
    holder.__egretPresenceStream = handle;
    window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (/\/api\/v1\/ws\/[^/]+\/sheets\/[^/]+\/stream(\?|$)/.test(url)) {
        handle.opened += 1;
        const body = new ReadableStream<Uint8Array>({
          start(controller) {
            controllers.add(controller);
            init?.signal?.addEventListener("abort", () => {
              controllers.delete(controller);
              try {
                controller.error(new DOMException("aborted", "AbortError"));
              } catch {
                /* already closed */
              }
            });
          },
        });
        return new Response(body, { status: 200, headers: { "Content-Type": "text/event-stream" } });
      }
      return original(input, init);
    };
  });
}

async function pushEvents(page: Page, ...frames: string[]) {
  await expect.poll(() => page.evaluate(() => (window as unknown as { __egretPresenceStream?: StreamHandle }).__egretPresenceStream?.opened ?? 0)).toBeGreaterThan(0);
  await page.evaluate(fs => (window as unknown as { __egretPresenceStream?: StreamHandle }).__egretPresenceStream?.push(fs), frames);
}

interface ApiLog {
  presencePosts: Record<string, unknown>[];
}

async function mockApi(page: Page, server: FakeSheetsServer, mode: "coedit" | "lease"): Promise<ApiLog> {
  const presencePosts: Record<string, unknown>[] = [];
  const permissions = ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"];
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "ada@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions }]);
    }
    if (path === `/api/ws/${WS}/members`) return json({ error: "forbidden", code: "forbidden" }, 403);
    if (path === `/api/ws/${WS}/folders/sheets` && req.method() === "GET") return json([]);
    if (path === `${WB_URL}/stream`) return json({ error: "the stream is mocked in the page", code: "bad_gateway" }, 500);
    if (path === `${WB_URL}/presence` && req.method() === "POST") {
      presencePosts.push(req.postDataJSON() as Record<string, unknown>);
      return route.fulfill({ status: 204, body: "" });
    }
    if (path === `${WB_URL}/edit` || path.startsWith(`${WB_URL}/edit/`)) {
      if (path === `${WB_URL}/edit/start`) return json({ error: "Editing together needs no lease", code: "coedit_active", details: {} }, 409);
      if (path === `${WB_URL}/edit/release` || path === `${WB_URL}/edit/request`) return route.fulfill({ status: 204, body: "" });
      return json(editState(server, mode === "coedit"));
    }
    if (path.includes("/comments") || path.includes("/mentions")) return json({ error: "not implemented", code: "not_implemented" }, 501);
    const reply = server.handle(req.method(), `${path}${url.search}`, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    return route.fulfill({
      status: reply.status,
      contentType: "application/json",
      headers: reply.headers,
      body: reply.body === undefined ? undefined : JSON.stringify(reply.body),
    });
  });
  return { presencePosts };
}

async function openWorkbook(page: Page, opts: { mode: "coedit" | "lease"; theme?: "light" | "dark"; width?: number; height?: number }) {
  if (opts.width !== undefined && opts.height !== undefined) await page.setViewportSize({ width: opts.width, height: opts.height });
  if (opts.theme !== undefined) await page.addInitScript(t => localStorage.setItem("egret-theme", t), opts.theme);
  const server = makeServer();
  await installMockStream(page);
  const api = await mockApi(page, server, opts.mode);
  await page.goto(`${BASE}/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 30_000 });
  return { server, api };
}

const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};
const nameBox = (page: Page) => page.getByRole("textbox", { name: "Name box" });
const visiblePeople = (page: Page) => page.getByRole("button", { name: /people here/ });

test.describe("Sheets: people on the sheet, mocked API and stream (T15)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_COEDIT_PRESENCE_MOCK=1 (mock API/stream, Vite dev server)");
  test.setTimeout(90_000);

  for (const theme of ["light", "dark"] as const) {
    test(`two people on the sheet and your other tab (${theme})`, async ({ page }) => {
      const { server, api } = await openWorkbook(page, { mode: "coedit", theme, width: 1440, height: 900 });
      await pushEvents(page, frame("hello", editState(server, true)), frame("presence", lanEvent()), frame("presence", minhEvent()));

      // Two people's avatars, cursors and name tags: Lan viewing (solid), Minh editing (dashed).
      await expect(page.getByRole("button", { name: "2 people here" })).toBeVisible();
      await expect(page.locator('[data-presence-tag="c-lan"]')).toHaveText("Lan");
      await expect(page.locator('[data-presence-tag="c-minh"]')).toHaveText("Minh");
      await expect(page.locator('[data-presence-client="c-lan"]').first()).toHaveCSS("border-top-style", "solid");
      await expect(page.locator('[data-presence-client="c-lan"]').first()).toHaveCSS("border-top-width", "2px");
      await expect(page.locator('[data-presence-client="c-minh"]').first()).toHaveCSS("border-top-style", "dashed");
      await expect(page.getByRole("tab", { name: /Plan — Lan, Minh are on this sheet/ })).toBeVisible();

      // This person's second tab: a third avatar and the words "You, another tab".
      await pushEvents(page, frame("presence", ownOtherTab()));
      await expect(page.getByRole("button", { name: "3 people here" })).toBeVisible();
      await expect(page.locator('[data-presence-tag="c-ada2"]')).toHaveText("You, another tab");

      // The list: names as text, sheet and viewing/editing; screenshot with the list open too.
      await visiblePeople(page).click();
      const list = page.getByRole("list", { name: "People here" });
      await expect(list).toContainText("Lan");
      await expect(list).toContainText("Minh");
      await expect(list).toContainText("You, another tab");
      await expect(list).toContainText("Plan");
      await expect(list).toContainText("viewing");
      await expect(list).toContainText("editing");
      await page.waitForTimeout(300);
      await shot(page, `presence-list-${theme}`);
      await page.keyboard.press("Escape");
      await expect(list).toHaveCount(0);
      await page.waitForTimeout(200);
      await shot(page, `presence-${theme}`);

      // Clicking a person goes to their cell, and this tab's own selection is sent through POST …/presence.
      await visiblePeople(page).click();
      await list.getByRole("button", { name: /Lan/ }).click();
      await expect(nameBox(page)).toHaveValue("B2");
      await expect
        .poll(() => api.presencePosts.some(p => p.tab === "s1" && p.sel !== null && typeof p.sel === "object" && (p.sel as { r0: number; c0: number }).r0 === 1 && (p.sel as { r0: number; c0: number }).c0 === 1))
        .toBe(true);
    });
  }

  test("clicking somebody on another sheet opens that sheet at their cell", async ({ page }) => {
    const { server } = await openWorkbook(page, { mode: "coedit", width: 1280, height: 800 });
    await pushEvents(page, frame("hello", editState(server, true)), frame("presence", lanEvent()), frame("presence", minhEvent({ tab: "s2", sel: { r0: 0, c0: 0, r1: 0, c1: 0 }, editing: false })));
    await expect(page.getByRole("button", { name: "2 people here" })).toBeVisible();
    await expect(page.getByRole("tab", { name: /Budget — Minh is on this sheet/ })).toBeVisible();
    await visiblePeople(page).click();
    const list = page.getByRole("list", { name: "People here" });
    await list.getByRole("button", { name: /Minh/ }).click();
    await expect(page.getByRole("tab", { name: /Budget/ })).toHaveAttribute("aria-selected", "true");
    await expect(nameBox(page)).toHaveValue("A1");
  });

  test("390 px, dark: avatars only, nothing scrolls sideways", async ({ page }) => {
    const { server } = await openWorkbook(page, { mode: "coedit", theme: "dark", width: 390, height: 844 });
    await pushEvents(page, frame("hello", editState(server, true)), frame("presence", lanEvent()), frame("presence", minhEvent()), frame("presence", ownOtherTab()));
    await expect(page.getByRole("button", { name: "3 people here" })).toBeVisible();
    const avatars = page.locator("[data-presence-avatar]");
    await expect(avatars).toHaveCount(3);
    for (let i = 0; i < 3; i++) {
      const box = (await avatars.nth(i).boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(390);
    }
    // Avatars only: what is visible in the bar is the three initials (the announcement is sr-only, the +N hidden).
    const trailing = page.locator('[data-name="menubar-trailing"]');
    const visibleText = await trailing.evaluate(el => {
      const clone = el.cloneNode(true) as HTMLElement;
      clone.querySelectorAll(".sr-only").forEach(n => n.remove());
      return clone.textContent ?? "";
    });
    expect(visibleText).toBe("LMY");
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    expect(overflow).toBeLessThanOrEqual(0);
    await page.waitForTimeout(200);
    await shot(page, "presence-390-dark");
  });

  test("co-editing off: no presence UI, no presence request, a presence event changes nothing", async ({ page }) => {
    const { server, api } = await openWorkbook(page, { mode: "lease", width: 1280, height: 800 });
    await pushEvents(page, frame("hello", editState(server, false)), frame("presence", lanEvent()));
    await page.waitForTimeout(400);
    await expect(page.locator('[data-name="presence-avatars"]')).toHaveCount(0);
    await expect(page.locator('[data-name="presence-layer"]')).toHaveCount(0);
    await expect(page.locator("[data-presence-client]")).toHaveCount(0);
    await nameBox(page).fill("B2");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(600);
    expect(api.presencePosts).toEqual([]);
  });
});
