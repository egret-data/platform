import { expect, test, type Browser, type Page } from "@playwright/test";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import { CoeditMockServer, sse } from "../../src/components/sheets/coedit/__tests__/coeditServer";
import type { WorkbookDoc } from "../../src/api/generated/model";

/**
 * Co-editing T13: two people type on the same sheet over the mocked co-edit server (T1 contract) and a mocked
 * SSE stream. Each page's write is answered by the shared server and announced on the other page's stream; the
 * other page reads its visible rows and shows the text. The second person overwrites a cell of the first: the
 * first page flashes it and says who changed which cell in the status bar.
 * Opt-in: EGRET_E2E_SHEETS_COEDIT_TYPING_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_COEDIT_TYPING_MOCK === "1";
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

const ADA = { id: "u1", name: "Ada" };
const LAN = { id: "u2", name: "Lan" };

function workbookDoc(): WorkbookDoc {
  return {
    schema: 2,
    active_tab: "s1",
    tabs: [
      { key: "s1", name: "Plan", kind: "sheet" },
      { key: "s2", name: "Notes", kind: "sheet" },
    ],
  };
}

interface StreamHandle {
  opened: () => number;
  push: (frames: string[]) => void;
  queries: () => string[];
}

async function installMockStream(page: Page, handleName: string) {
  await page.addInitScript((name: string) => {
    const holder = window as unknown as { [k: string]: { opened: number; queries: string[]; push: (frames: string[]) => void } };
    const original = window.fetch.bind(window);
    const encoder = new TextEncoder();
    const controllers = new Set<ReadableStreamDefaultController<Uint8Array>>();
    const handle = {
      opened: 0,
      queries: [] as string[],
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
        handle.queries.push(url);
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

const streamOf = (page: Page, handleName: string) =>
  page.evaluate((name: string) => {
    const h = (window as unknown as Record<string, StreamHandle | undefined>)[name];
    return { opened: h?.opened ?? 0, queries: h?.queries ?? [] };
  }, handleName);

async function pushEvents(page: Page, handleName: string, ...frames: string[]) {
  await expect.poll(async () => (await streamOf(page, handleName)).opened).toBeGreaterThan(0);
  await page.evaluate(
    ([name, fs]) => {
      const h = (window as unknown as Record<string, StreamHandle | undefined>)[name as string];
      h?.push(fs as string[]);
    },
    [handleName, frames] as const,
  );
}

async function mockApi(page: Page, server: CoeditMockServer, person: { id: string; name: string }) {
  const fake = new FakeSheetsServer();
  fake.workbook = { ...fake.workbook, name: "Team Sheet", doc: workbookDoc() };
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

async function openAs(browser: Browser, server: CoeditMockServer, person: { id: string; name: string }, handleName: string) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  await installMockStream(page, handleName);
  await mockApi(page, server, person);
  await page.goto(`${BASE}/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 30_000 });
  return { context, page };
}

const goTo = async (page: Page, address: string) => {
  const box = page.getByRole("textbox", { name: "Name box" });
  await box.fill(address);
  await box.press("Enter");
  await expect.poll(() => page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')!.contains(document.activeElement))).toBe(true);
};

const clipboard = (page: Page) => page.evaluate(() => navigator.clipboard.readText());

async function copyCell(page: Page, address: string): Promise<string> {
  await goTo(page, address);
  await page.evaluate(() => navigator.clipboard.writeText(""));
  await page.keyboard.press("ControlOrMeta+c");
  await page.waitForTimeout(50);
  await expect.poll(() => clipboard(page)).not.toBe("");
  return (await clipboard(page)).replace(/\r?\n$/, "");
}

async function expectCell(page: Page, address: string, text: string): Promise<void> {
  await expect.poll(async () => copyCell(page, address), { timeout: 10_000 }).toBe(text);
}

async function typeAt(page: Page, address: string, text: string) {
  await goTo(page, address);
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
}

test.describe("Sheets: two people typing together, mocked server and stream (T13)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_COEDIT_TYPING_MOCK=1 (mock API/stream, Vite dev server)");
  test.setTimeout(120_000);

  test("two people type, each sees the other's text; an overwrite flashes and the status bar names it", async ({ browser }) => {
    const server = new CoeditMockServer([
      { key: "s1", rows: 30, cols: 10 },
      { key: "s2", rows: 30, cols: 10 },
    ]);
    server.refreshMinMs = 0;
    const ada = await openAs(browser, server, ADA, "__adaStream");
    const lan = await openAs(browser, server, LAN, "__lanStream");
    try {
      const hello = sse("hello", server.editState("coedit"));
      await pushEvents(ada.page, "__adaStream", hello);
      await pushEvents(lan.page, "__lanStream", hello);
      // Edited together: the presence layer exists (off would not render it) and no lease bar is shown.
      await expect(ada.page.locator('[data-name="presence-layer"]')).toBeAttached({ timeout: 10_000 });
      await expect(lan.page.locator('[data-name="presence-layer"]')).toBeAttached({ timeout: 10_000 });
      await expect(ada.page.getByRole("button", { name: /Ask to edit/ })).toHaveCount(0);

      // Ada types in B2; the server answers with a write; Lan hears its `edits` event and reads it.
      await typeAt(ada.page, "B2", "from-ada");
      await expect.poll(() => server.cellsOf("s1").find(c => c.r === 1 && c.c === 1)?.i).toBe("from-ada");
      const post = server.requests.find(r => r.path === "/tabs/s1/cells")!;
      expect(String(post.headers["X-Egret-Sheet-Write"])).toMatch(/\S/);
      expect(post.headers["If-Match"]).toBeUndefined();
      const adaEvent = server.events[server.events.length - 1]!;
      const lanReadsBefore = server.reads;
      await pushEvents(lan.page, "__lanStream", sse("edits", adaEvent));
      await expect.poll(() => server.reads).toBeGreaterThan(lanReadsBefore);
      await expectCell(lan.page, "B2", "from-ada");

      // Lan types in C3; Ada hears it and reads it too.
      await typeAt(lan.page, "C3", "from-lan");
      await expect.poll(() => server.cellsOf("s1").find(c => c.r === 2 && c.c === 2)?.i).toBe("from-lan");
      const lanEvent = server.events[server.events.length - 1]!;
      const adaReadsBefore = server.reads;
      await pushEvents(ada.page, "__adaStream", sse("edits", lanEvent));
      await expect.poll(() => server.reads).toBeGreaterThan(adaReadsBefore);
      await expectCell(ada.page, "C3", "from-lan");
      await expectCell(ada.page, "B2", "from-ada");

      // Both type at the same time in different cells; both writes land and each page shows both texts.
      await typeAt(ada.page, "D4", "ada-two");
      await typeAt(lan.page, "E5", "lan-two");
      await expect.poll(() => server.cellsOf("s1").find(c => c.r === 3 && c.c === 3)?.i).toBe("ada-two");
      await expect.poll(() => server.cellsOf("s1").find(c => c.r === 4 && c.c === 4)?.i).toBe("lan-two");
      const fresh = server.events.slice(-2);
      await pushEvents(lan.page, "__lanStream", ...fresh.map(e => sse("edits", e)));
      await pushEvents(ada.page, "__adaStream", ...fresh.map(e => sse("edits", e)));
      await expectCell(lan.page, "D4", "ada-two");
      await expectCell(ada.page, "E5", "lan-two");

      // Lan overwrites Ada's B2: Ada's status bar says "Lan changed B2" and the sheet shows Lan's text.
      const readsBeforeOverwrite = server.reads;
      await typeAt(lan.page, "B2", "lan-takes");
      await expect.poll(() => server.cellsOf("s1").find(c => c.r === 1 && c.c === 1)?.i).toBe("lan-takes");
      await pushEvents(ada.page, "__adaStream", sse("edits", server.events[server.events.length - 1]!));
      await expect(ada.page.locator('[data-name="coedit-status"]')).toContainText("Lan changed B2", { timeout: 10_000 });
      await expect.poll(() => server.reads).toBeGreaterThan(readsBeforeOverwrite);
      await expectCell(ada.page, "B2", "lan-takes");
      // The stream carries the tab's client id.
      const query = (await streamOf(ada.page, "__adaStream")).queries[0] ?? "";
      expect(query).toContain("client=");
    } finally {
      await ada.context.close();
      await lan.context.close();
    }
  });
});
