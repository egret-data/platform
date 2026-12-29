import { expect, test, type Browser, type Page } from "@playwright/test";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import { CoeditMockServer, sse } from "../../src/components/sheets/coedit/__tests__/coeditServer";
import type { MockCell } from "../../src/components/sheets/coedit/__tests__/coeditServer";
import type { WorkbookDoc } from "../../src/api/generated/model";

/**
 * T17 docs screenshots of co-editing, from the mocked screens (same mock server and stream as T13/T15/T16), light
 * theme, twice the pixel density, cropped to the region the picture is about. Opt-in:
 * EGRET_E2E_SHEETS_COEDIT_DOCS_MOCK=1 with Vite on EGRET_E2E_BASE_URL; PNGs go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_COEDIT_DOCS_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

const ADA = { id: "u1", name: "Ada" };
const LAN = { id: "u2", name: "Lan" };
const MINH = { id: "u3", name: "Minh" };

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

function cell(r: number, c: number, input: string): MockCell {
  const value = /^-?\d+(\.\d+)?$/.test(input)
    ? { t: "n" as const, v: input }
    : { t: "s" as const, v: input };
  return { r, c, i: input, v: value, f: input.startsWith("=") ? input : null, s: 0 };
}

const SEED: MockCell[] = [
  cell(0, 0, "Region"),
  cell(0, 1, "Revenue"),
  cell(0, 2, "Orders"),
  cell(1, 0, "North"),
  cell(1, 1, "1200"),
  cell(1, 2, "24"),
  cell(2, 0, "South"),
  cell(2, 1, "980"),
  cell(2, 2, "18"),
  cell(3, 0, "East"),
  cell(3, 1, "760"),
  cell(3, 2, "14"),
  cell(4, 0, "West"),
  cell(4, 1, "640"),
  cell(4, 2, "11"),
];

interface StreamHandle {
  opened: () => number;
  push: (frames: string[]) => void;
}

async function installMockStream(page: Page, handleName: string) {
  await page.addInitScript((name: string) => {
    const holder = window as unknown as { [k: string]: { opened: number; push: (frames: string[]) => void } };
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
    holder[name] = handle;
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
  }, handleName);
}

async function streamOpened(page: Page, handleName: string) {
  return page.evaluate((name: string) => (window as unknown as Record<string, StreamHandle | undefined>)[name]?.opened ?? 0, handleName);
}

async function pushEvents(page: Page, handleName: string, ...frames: string[]) {
  await expect.poll(() => streamOpened(page, handleName)).toBeGreaterThan(0);
  await page.evaluate(
    ([name, fs]) => {
      const h = (window as unknown as Record<string, StreamHandle | undefined>)[name as string];
      h?.push(fs as string[]);
    },
    [handleName, frames] as const,
  );
}

async function mockApi(page: Page, server: CoeditMockServer, person: { id: string; name: string }, controls: { failWrites: boolean }) {
  const fake = new FakeSheetsServer();
  fake.workbook = { ...fake.workbook, name: "Revenue 2026", doc: workbookDoc() };
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
      route.fulfill({ status, contentType: "application/json", headers, body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: person.id, email: `${person.name.toLowerCase()}@example.com`, platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"] }]);
    }
    if (path === `/api/ws/${WS}/members`) return json({ error: "forbidden", code: "forbidden" }, 403);
    if (path === `/api/ws/${WS}/folders/sheets` && req.method() === "GET") return json([]);
    if (path === `${WB_URL}/stream`) return json({ error: "the stream is mocked in the page", code: "bad_gateway" }, 500);
    if (path === `${WB_URL}/presence` && req.method() === "POST") return route.fulfill({ status: 204, body: "" });
    if (path === `${WB_URL}/edit` || path.startsWith(`${WB_URL}/edit/`)) {
      if (path === `${WB_URL}/edit/start`) return json({ error: "Edited together", code: "coedit_active", details: {} }, 409);
      if (path === `${WB_URL}/edit/release` || path === `${WB_URL}/edit/request`) return route.fulfill({ status: 204, body: "" });
      return json(server.editState("coedit"));
    }
    if (path.includes("/comments") || path.includes("/mentions")) return json({ error: "not implemented", code: "not_implemented" }, 501);
    if (path === `/api/v1/ws/${WS}/sheets/${WORKBOOK}` && req.method() === "GET") {
      return json({ ...fake.workbook, version: server.version }, 200, { etag: `"${server.rev}"` });
    }
    const tabMatch = path.match(/^\/api\/v1\/ws\/[^/]+\/sheets\/[^/]+\/tabs\/([^/]+)\/(open|cells\/read|cells)$/);
    if (tabMatch !== null) {
      const tab = decodeURIComponent(tabMatch[1]!);
      const action = tabMatch[2]!;
      if (action === "open" && req.method() === "POST") {
        return json({ kind: "sheet", session: `sess-${tab}`, columns: [], data_as_of: null, pinned: false, sheet: server.snapshot(tab), objects: [], pivots_pending: false });
      }
      if (action === "cells/read" && req.method() === "POST") {
        const body = req.postDataJSON() as { range: { r0: number; c0: number; r1: number; c1: number } };
        return json({ cells: server.readCells(tab, body.range).cells });
      }
      if (action === "cells" && req.method() === "POST") {
        if (controls.failWrites) return route.abort("failed");
        const body = req.postDataJSON() as { client?: string; ops: Record<string, unknown>[] };
        const headers = await req.allHeaders();
        if (typeof body.client === "string" && body.client !== "") server.registerClient(body.client, person);
        const reply = server.write({ tab, body, headers });
        return json(reply.body ?? {}, reply.status, reply.headers ?? {});
      }
    }
    const reply = fake.handle(req.method(), `${path}${url.search}`, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}

const frame = (event: string, data: unknown) => sse(event, data);

const presenceFrame = (client: string, user: { id: string; name: string }, color: number, sel: { r0: number; c0: number; r1: number; c1: number }, editing: boolean) =>
  frame("presence", { client, user, color, tab: "s1", sel, object: null, editing, left: false });

async function openAs(browser: Browser, server: CoeditMockServer, person: { id: string; name: string }, handleName: string) {
  const context = await browser.newContext({
    viewport: { width: 1100, height: 640 },
    deviceScaleFactor: 2,
    colorScheme: "light",
    permissions: ["clipboard-read", "clipboard-write"],
  });
  await context.addInitScript(() => localStorage.setItem("egret-theme", "light"));
  const page = await context.newPage();
  const controls = { failWrites: false };
  await installMockStream(page, handleName);
  await mockApi(page, server, person, controls);
  await page.goto(`${BASE}/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 30_000 });
  await pushEvents(page, handleName, frame("hello", server.editState("coedit")));
  return { context, page, controls };
}

const goTo = async (page: Page, address: string) => {
  const box = page.getByRole("textbox", { name: "Name box" });
  await box.fill(address);
  await box.press("Enter");
  await expect.poll(() => page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')!.contains(document.activeElement))).toBe(true);
};

async function typeAt(page: Page, address: string, text: string) {
  await goTo(page, address);
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
}

const box = async (page: Page, selector: string) => {
  const b = await page.locator(selector).first().boundingBox();
  if (b === null) throw new Error(`no box for ${selector}`);
  return b;
};

/** From the title row down to the bottom bar, 808 CSS px wide, like the other Sheets pictures. */
async function shootSheet(page: Page, file: string) {
  await page.waitForTimeout(150);
  const title = await box(page, '[data-name="title-row"]');
  const grid = await box(page, '[data-name="sheet-tab-grid"]');
  const bottom = await box(page, '[data-name="bottom-bar"]');
  const left = grid.x - 9;
  const top = title.y - 7;
  await page.screenshot({
    path: file,
    clip: { x: left, y: top, width: Math.min(808, 1100 - left), height: bottom.y + bottom.height - top + 8 },
  });
}

/** From the title row down to the banner (plus a few rows of the grid), 808 CSS px wide. */
async function shootSheetTop(page: Page, file: string) {
  await page.waitForTimeout(150);
  const title = await box(page, '[data-name="title-row"]');
  const grid = await box(page, '[data-name="sheet-tab-grid"]');
  const left = grid.x - 9;
  const top = title.y - 7;
  const banner = await page.locator('[data-name="coedit-banner"]').first().boundingBox();
  const bottom = banner === null ? grid.y + 180 : banner.y + banner.height + 105;
  await page.screenshot({
    path: file,
    clip: { x: left, y: top, width: Math.min(808, 1100 - left), height: Math.min(bottom - top, 640 - top) },
  });
}

const peopleShot = (server: CoeditMockServer) => [
  presenceFrame("c-lan", LAN, 2, { r0: 1, c0: 1, r1: 1, c1: 1 }, false),
  presenceFrame("c-minh", MINH, 5, { r0: 3, c0: 3, r1: 3, c1: 3 }, true),
];

test.describe("Sheets: co-editing docs screenshots, mocked screens (T17)", () => {
  test.skip(!ENABLED || !SHOTS, "opt-in: EGRET_E2E_SHEETS_COEDIT_DOCS_MOCK=1 and EGRET_E2E_SHOTS");
  test.setTimeout(120_000);

  test("two people on the sheet, and the people list", async ({ browser }) => {
    const server = new CoeditMockServer([{ key: "s1", rows: 30, cols: 10, cells: SEED }, { key: "s2", rows: 30, cols: 10 }]);
    const { context, page } = await openAs(browser, server, ADA, "__docsStream");
    try {
      const pushes = peopleShot(server);
      await pushEvents(page, "__docsStream", ...pushes);
      await expect(page.getByRole("button", { name: "2 people here" })).toBeVisible({ timeout: 10_000 });
      await expect(page.locator('[data-presence-tag="c-lan"]')).toHaveText("Lan");
      await expect(page.locator('[data-presence-tag="c-minh"]')).toHaveText("Minh");
      await expect(page.locator('[data-presence-client="c-lan"]').first()).toHaveCSS("border-top-style", "solid");
      await expect(page.locator('[data-presence-client="c-minh"]').first()).toHaveCSS("border-top-style", "dashed");
      // Push again right before the shot so the name tags (3 s) are still there.
      await pushEvents(page, "__docsStream", ...pushes);
      await expect(page.locator('[data-presence-tag="c-lan"]')).toHaveText("Lan");
      await shootSheet(page, `${SHOTS}/edit-together-light.png`);

      // The people list: names, sheet and viewing/editing.
      await page.getByRole("button", { name: "2 people here" }).click();
      const list = page.getByRole("list", { name: "People here" });
      await expect(list).toContainText("Lan");
      await expect(list).toContainText("Minh");
      await expect(list).toContainText("Plan");
      await expect(list).toContainText("viewing");
      await expect(list).toContainText("editing");
      const title = await box(page, '[data-name="title-row"]');
      const listBox = await box(page, 'ul[aria-label="People here"]');
      const grid = await box(page, '[data-name="sheet-tab-grid"]');
      const left = Math.max(0, Math.min(grid.x - 9, listBox.x - 90));
      const width = Math.min(808, 1100 - left);
      await page.waitForTimeout(150);
      await page.screenshot({
        path: `${SHOTS}/people-here-light.png`,
        clip: { x: left, y: title.y - 7, width, height: listBox.y + listBox.height - (title.y - 7) + 24 },
      });
    } finally {
      await context.close();
    }
  });

  test("offline: the banner after 5 s, with the typed change waiting", async ({ browser }) => {
    const server = new CoeditMockServer([{ key: "s1", rows: 30, cols: 10, cells: SEED }, { key: "s2", rows: 30, cols: 10 }]);
    const { context, page, controls } = await openAs(browser, server, ADA, "__docsOfflineStream");
    try {
      controls.failWrites = true;
      await typeAt(page, "B3", "1500");
      await expect(page.locator('[data-name="coedit-banner"]')).toContainText("Offline. Your changes will be sent when you reconnect.", { timeout: 20_000 });
      await shootSheetTop(page, `${SHOTS}/edit-together-offline-light.png`);
    } finally {
      await context.close();
    }
  });

  test("write access lost: the sentence and the kept changes to copy", async ({ browser }) => {
    const server = new CoeditMockServer([{ key: "s1", rows: 30, cols: 10, cells: SEED }, { key: "s2", rows: 30, cols: 10 }]);
    const { context, page } = await openAs(browser, server, ADA, "__docsKeptStream");
    try {
      server.nextError = () => ({ status: 403, body: { error: "You can no longer edit this workbook.", code: "forbidden" } });
      await typeAt(page, "B3", "1500");
      const banner = page.locator('[data-name="coedit-banner"]');
      await expect(banner).toContainText("You can no longer edit this workbook. Your last changes are kept for you to copy.", { timeout: 15_000 });
      await expect(banner.getByLabel("Unsaved changes")).toContainText("1 unsaved change that did not reach the workbook.");
      await expect(banner.getByLabel("Unsaved changes")).toContainText("B3: 1500");
      await shootSheetTop(page, `${SHOTS}/edit-together-kept-light.png`);
    } finally {
      await context.close();
    }
  });

  test("undo of a cell another person changed keeps theirs and says so", async ({ browser }) => {
    const server = new CoeditMockServer([{ key: "s1", rows: 30, cols: 10, cells: SEED }, { key: "s2", rows: 30, cols: 10 }]);
    const { context, page } = await openAs(browser, server, ADA, "__docsUndoStream");
    try {
      await typeAt(page, "B2", "1300");
      await expect.poll(() => server.cellsOf("s1").find(c => c.r === 1 && c.c === 1)?.i).toBe("1300");
      const other = server.foreign("s1", "c-lan", [{ op: "set", r: 1, c: 1, input: "1250" }], LAN);
      await pushEvents(page, "__docsUndoStream", frame("edits", other.event));
      await expect(page.locator('[data-name="coedit-status"]')).toContainText("Lan changed B2", { timeout: 10_000 });
      await page.keyboard.press("Control+z");
      await expect(page.locator('[data-name="coedit-status"]')).toContainText("1 cells were kept because Lan changed them.", { timeout: 10_000 });
      const grid = await box(page, '[data-name="sheet-tab-grid"]');
      const bottom = await box(page, '[data-name="bottom-bar"]');
      await page.waitForTimeout(150);
      await page.screenshot({
        path: `${SHOTS}/undo-kept-light.png`,
        clip: { x: grid.x - 9, y: bottom.y - 6, width: Math.min(808, 1100 - (grid.x - 9)), height: bottom.height + 14 },
      });
    } finally {
      await context.close();
    }
  });

  test("Workspace settings: Edit together, off by default", async ({ browser }) => {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, colorScheme: "light" });
    await context.addInitScript(() => localStorage.setItem("egret-theme", "light"));
    const page = await context.newPage();
    const settings = {
      max_tabs: 20,
      window_max_rows: 500,
      copy_max_cells: 100_000,
      max_cells: 200_000,
      max_calc_columns: 50,
      max_sheet_rows: 100_000,
      viz_max_rows: 10_000,
      paste_from_data: "allow",
      import_max_mb: 100,
      export_max_rows: 1_000_000,
      refresh_schedules: "allow",
      coedit: "off",
    };
    await page.route(u => u.pathname.startsWith("/api/"), async route => {
      const req = route.request();
      const url = new URL(req.url());
      const path = url.pathname;
      const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
      if (path === "/api/auth/me") return json({ user_id: "u1", email: "admin@example.com", platform_roles: [], permissions: [] });
      if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
      if (path === "/api/me/workspaces") {
        return json([
          {
            id: "w1",
            slug: WS,
            name: "Acme",
            status: "active",
            created_at: "2026-01-01T00:00:00Z",
            features: ["sheets"],
            permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read", "workspace:manage_members"],
          },
        ]);
      }
      if (path === `/api/v1/ws/${WS}/sheets/settings`) return json(settings);
      if (path === `/api/v1/ws/${WS}/sheets/schedules`) return json({ items: [] });
      return json({ detail: "not mocked" }, 404);
    });
    try {
      await page.goto(`${BASE}/explore/${WS}/settings/sheets`);
      await expect(page.getByRole("heading", { name: "Egret Sheets", level: 2 })).toBeVisible();
      const select = page.getByRole("combobox", { name: "Edit together" });
      await expect(select).toHaveText("Off");
      await expect(page.locator('section[aria-labelledby="sheets-limits-h"]')).toContainText(
        "Off: one person edits a workbook at a time. On: up to 20 people edit together, and every change is sent as it is typed.",
      );
      const heading = await box(page, 'h2:has-text("Egret Sheets")');
      const section = await box(page, 'section[aria-labelledby="sheets-limits-h"]');
      await page.waitForTimeout(200);
      await page.screenshot({
        path: `${SHOTS}/settings-edit-together-light.png`,
        clip: {
          x: section.x - 16,
          y: heading.y - 20,
          width: Math.min(section.width + 32, 1440),
          height: section.y + section.height - heading.y + 36,
        },
      });
    } finally {
      await context.close();
    }
  });
});
