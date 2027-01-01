import { expect, test, type Page, type Request } from "@playwright/test";
import { settled } from "./settled";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import { applied, failedView, gone, header, na, num, PENDING, PIVOT, snap, text, view } from "../../src/components/sheets/objects/pivot/__tests__/pivotFixtures";
import type { ObjectHeader, PivotView, SheetCell } from "../../src/api/generated/model";
import type { ApplyOpsResponse, CellOp } from "../../src/components/sheets/grid/sheet/types";

/**
 * Plan G4 T9: a pivot's output as cells of a sheet, on the workbook page over a mock API: open → pending → placed, the states, and
 * what the keys and the mouse do on such a cell. What a cell shows is read from the text the grid keeps for screen readers.
 * Opt-in: EGRET_E2E_SHEETS_G4_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots (and a video) go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G4_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

if (SHOTS) test.use({ video: { mode: "on", size: { width: 1440, height: 900 } } });

const GROUPS = view({ extent: { rows: 6, cols: 3 }, toggles: [{ r: 1, c: 0, collapsed: false }, { r: 4, c: 0, collapsed: true }] });
const cells = (north = "1,240"): SheetCell[] => [
  text(1, 1, "Region"), text(1, 2, "Product"), text(1, 3, "Revenue"),
  text(2, 1, "North"), text(2, 2, "Coffee"), { ...num(2, 3, "1240"), f: north },
  text(3, 2, "Tea"), { ...num(3, 3, "860"), f: "860" },
  text(4, 1, "North total"), { ...num(4, 3, "2100"), f: "2,100" },
  text(5, 1, "South total"), { ...num(5, 3, "1520"), f: "1,520" },
  text(6, 1, "Grand total"), { ...num(6, 3, "3620"), f: "3,620" },
];
const formula = (v: SheetCell) => [text(1, 5, "Twice the total", "Twice the total"), v];
const TWICE = "=D7*2";
const DONE = [...cells(), ...formula({ ...num(1, 6, "7240", TWICE), f: "7,240" })];
const WAITING = [na(1, 1), ...formula(na(1, 6, TWICE))];

interface Mock {
  server: FakeSheetsServer;
  open: { cells: SheetCell[]; headers: ObjectHeader[]; pending: boolean };
  runs: { pivots: string[] }[];
  /** Lets the oldest waiting `pivots/run` answer. */
  land: (cells: SheetCell[], pivot: PivotView, pending?: boolean) => Promise<void>;
  ops: CellOp[][];
  reply: Partial<ApplyOpsResponse>;
}

async function workbook(page: Page, open: Mock["open"], theme: "light" | "dark" = "light"): Promise<Mock> {
  const server = new FakeSheetsServer();
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [PIVOT] }] } };
  const waiting: { req: Request; answer: (body: unknown) => void }[] = [];
  const mock: Mock = {
    server, open, runs: [], ops: [], reply: {},
    land: async (list, pivot, pending = false) => {
      await expect.poll(() => waiting.length).toBeGreaterThan(0);
      // The dev build mounts twice and lets the first call go: only the one that stays is answered.
      await page.waitForTimeout(200);
      await expect.poll(() => waiting.length).toBe(1);
      waiting.shift()!.answer({ sheet: snap(list), objects: [header(pivot)], ...(pending ? { pivots_pending: true } : {}) });
    },
  };
  // A call the page let go (the dev build mounts twice; a reload) is not one to answer or to count.
  page.on("requestfailed", (req) => {
    const at = waiting.findIndex((w) => w.req === req);
    if (at < 0) return;
    waiting.splice(at, 1);
    mock.runs.pop();
  });
  let rev = 3;
  let held = false;
  const me = { user: { id: "u1", name: "Ada" }, you: true, this_client: true };
  const state = () => ({ status: held ? "held" : "free", holder: held ? me : null, remaining_ms: null, idle_ms: null, handover: null, requests: [], can: { edit: true, take_over: false, comment: false }, rev, version: 3, layout_rev: 0, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000 });
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) }).catch(() => undefined);
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"] }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path === `${WB_URL}/edit/start`) {
      held = true;
      // Late, as on a busy server: "You are editing" then comes above the grid while the person goes on.
      await new Promise((done) => setTimeout(done, 300));
      return json({ lease_id: "lease-1", renew_every_ms: 15_000, state: state() });
    }
    if (path.startsWith(`${WB_URL}/edit`)) return json(state());
    if (path === `${WB_URL}/tabs/s1/open`) return json({ kind: "sheet", session: "s-1", columns: [], data_as_of: "2026-12-26T10:00:00Z", pinned: false, stale: [], warnings: [], refresh_mode: "on_open", point_at: null, sheet: snap(mock.open.cells), objects: mock.open.headers, ...(mock.open.pending ? { pivots_pending: true } : {}) });
    if (path === `${WB_URL}/tabs/s1/pivots/run`) {
      mock.runs.push(req.postDataJSON());
      return json(await new Promise((answer) => waiting.push({ req, answer })));
    }
    if (path === `${WB_URL}/tabs/s1/cells`) {
      mock.ops.push(req.postDataJSON().ops);
      rev += 1;
      return json(applied(rev, mock.reply));
    }
    const reply = server.handle(req.method(), path, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  // So a test can run a retry or polling timer out with `page.clock.runFor`.
  await page.clock.install();
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 30_000 });
  return mock;
}

const PLACED = { cells: DONE, headers: [header(GROUPS)], pending: false };
const PENDING_OPEN = { cells: WAITING, headers: [header(PENDING)], pending: true };
/** What the grid's own accessibility tree says of a cell. */
const shown = (page: Page, r: number, c: number) => page.locator(`[data-name="sheet-tab-grid"] canvas [role="row"][aria-rowindex="${r + 2}"] [role="gridcell"][aria-colindex="${c + 1}"]`).textContent();
/** The value of a formula cell, as it is read out when the cursor is on it. */
const says = async (page: Page, r: number, c: number, value: string) => {
  await click(page, r, c);
  await expect(page.locator('[data-name="active-cell-live"]')).toContainText(`, ${value}`);
};
const click = async (page: Page, r: number, c: number, dx = 60, count = 1) => {
  const b = (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!;
  await page.mouse.click(b.x + 46 + c * 120 + dx, b.y + 24 + r * 21 + 10, { clickCount: count });
};
const box = (page: Page) => page.locator('[data-object-id="p1"]');
const pill = (page: Page) => page.locator('[data-name="pivot-status"]');
/** The first edit puts a line above the grid, and the grid moves down: what is measured before that is not where it was. */
const editing = (page: Page) => expect(page.locator('[data-name="edit-bar"]')).toContainText("You are editing");
const gridTop = async (page: Page) => (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!.y;
const notice = (page: Page) => page.locator('[data-name="pivot-notice"]');
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/g4-t9-${name}.png` });
};

test.describe("Sheets G4 pivot cells (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G4_MOCK=1");

  for (const theme of ["light", "dark"] as const) {
    test(`open → pending → placed → an edit dims it → placed again, ${theme}`, async ({ page }) => {
      const m = await workbook(page, PENDING_OPEN, theme);
      await expect(box(page)).toContainText("Calculating…");
      await expect(pill(page)).toContainText("Calculating pivots… Cells that read a pivot show #N/A until then.");
      await says(page, 1, 6, "#N/A");
      await shot(page, `pending-${theme}`);
      await m.land(DONE, GROUPS);
      await expect.poll(() => shown(page, 2, 3)).toBe("1,240");
      await says(page, 1, 6, "7,240");
      expect(await shown(page, 2, 1)).toBe("▾ North");
      await expect(pill(page)).toHaveCount(0);
      await click(page, 2, 3);
      await expect(page.locator('[data-name="sheet-formula-bar"]')).toContainText("Pivot table (read-only)");
      await shot(page, `placed-${theme}`);

      m.reply = { headers: [header(PENDING)], pivots_pending: true, changed: [na(1, 1), ...cells().filter((c) => c.r !== 1 || c.c !== 1).map((c) => gone(c.r, c.c)), na(1, 6, TWICE)] };
      await click(page, 9, 1);
      await page.keyboard.type("note");
      await page.keyboard.press("Enter");
      await expect(page.locator('[data-name="pivot-dim"]')).toBeVisible();
      await editing(page);
      expect(await shown(page, 2, 3)).toBe("1,240");
      await says(page, 1, 6, "#N/A");
      await shot(page, `dimmed-${theme}`);
      expect(m.runs).toHaveLength(2);
      await m.land([...DONE.filter((c) => c.r !== 2 || c.c !== 3), { ...num(2, 3, "1300"), f: "1,300" }, text(9, 1, "note", "note")], GROUPS);
      await expect.poll(() => shown(page, 2, 3)).toBe("1,300");
      await expect(page.locator('[data-name="pivot-dim"]')).toHaveCount(0);
      expect(m.runs).toHaveLength(2);
    });

    test(`the states a pivot can be in, ${theme}`, async ({ page }) => {
      const states: [string, PivotView, string][] = [
        ["empty", failedView("empty", null), "Add a field to Rows and one to Values to see the pivot."],
        ["blocked", failedView("blocked", "This pivot needs B2:D7, but C4 is not empty. Clear those cells or move the pivot."), "C4 is not empty"],
        ["too-many", failedView("too_many_cells", "Too many cells; add a filter"), "Too many cells; add a filter"],
        ["error", failedView("error", "This pivot could not be calculated. Try again later.", "engine_error"), "could not be calculated"],
        ["forbidden", failedView("error", "You do not have read access to iceberg.sales.orders", "source_forbidden"), "You do not have access to iceberg.sales.orders"],
      ];
      const m = await workbook(page, { cells: [], headers: [header(states[0]![1])], pending: false }, theme);
      for (const [name, state, sentence] of states) {
        m.open = { cells: name === "blocked" ? [{ ...na(1, 1), v: { t: "e", v: "#SPILL!" } }, text(3, 2, "typed", "typed")] : name === "empty" ? [] : [na(1, 1)], headers: [header(state)], pending: false };
        await page.reload();
        await expect(box(page)).toContainText(sentence, { timeout: 30_000 });
        await shot(page, `${name}-${theme}`);
      }
      m.open = PENDING_OPEN;
      await page.reload();
      await m.land(WAITING, PENDING, true);
      await expect(pill(page)).toContainText("Some pivots are not calculated yet.");
      await expect(box(page)).toContainText("Not calculated yet");
      await shot(page, `stopped-${theme}`);
      const before = m.runs.length;
      // No run of its own, however long the page waits.
      await page.clock.runFor(60_000);
      await settled(page);
      expect(m.runs).toHaveLength(before);
      await pill(page).getByRole("button", { name: "Calculate again" }).click();
      await m.land(DONE, GROUPS);
      await expect.poll(() => shown(page, 6, 3)).toBe("3,620");
    });
  }

  test("typing, Delete, a paste and the fill handle's key leave the pivot alone and say why; the next cell takes them", async ({ page }) => {
    const m = await workbook(page, PLACED);
    await expect.poll(() => shown(page, 2, 3)).toBe("1,240");
    const top = await gridTop(page);
    for (const act of [
      () => page.keyboard.type("x"),
      () => page.keyboard.press("Delete"),
      () => page.keyboard.press("F2"),
      () => page.keyboard.press("ControlOrMeta+d"),
      () => page.evaluate(() => {
        const data = new DataTransfer();
        data.setData("text/plain", "pasted");
        document.activeElement!.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
      }),
    ]) {
      await click(page, 9, 1);
      await expect(notice(page)).toHaveText("");
      await click(page, 2, 3);
      await act();
      await expect(notice(page)).toHaveText("Pivot table (read-only)");
      await expect(page.locator('[data-name="cell-editor"]')).toHaveCount(0);
      expect(await gridTop(page)).toBe(top);
    }
    await shot(page, "refused");
    expect(m.ops).toEqual([]);
    await click(page, 7, 1);
    await page.keyboard.type("mine");
    await page.keyboard.press("Enter");
    await expect.poll(() => m.ops).toEqual([[{ op: "set", r: 7, c: 1, input: "mine" }]]);
  });

  test("= then a press on a pivot cell puts its address in, a drag its range", async ({ page }) => {
    const m = await workbook(page, PLACED);
    await expect.poll(() => shown(page, 2, 3)).toBe("1,240");
    await click(page, 9, 1);
    await page.keyboard.type("=SUM(");
    await editing(page);
    await click(page, 2, 3);
    const editor = page.locator('[data-name="cell-editor"] textarea');
    await expect(editor).toHaveValue("=SUM(D3");
    const b = (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!;
    await page.mouse.move(b.x + 46 + 3 * 120 + 60, b.y + 24 + 2 * 21 + 10);
    await page.mouse.down();
    await page.mouse.move(b.x + 46 + 3 * 120 + 60, b.y + 24 + 3 * 21 + 10, { steps: 5 });
    await page.mouse.up();
    await expect(editor).toHaveValue("=SUM(D3:D4");
    await expect(editor).toBeFocused();
    await shot(page, "point");
    await page.keyboard.type(")");
    await page.keyboard.press("Enter");
    await expect.poll(() => m.ops).toEqual([[{ op: "set", r: 9, c: 1, input: "=SUM(D3:D4)" }]]);
  });

  test("a group closes by a press on its mark and opens by Enter; a press on the text only selects", async ({ page }) => {
    const m = await workbook(page, PLACED);
    await expect.poll(() => shown(page, 2, 1)).toBe("▾ North");
    // The other group's text: a toggle sent for this press would hold the queue, and be the write seen below.
    await click(page, 5, 1, 80);
    await expect(page.getByRole("textbox", { name: "Name box" })).toHaveValue("B6");
    const closed = view({ extent: { rows: 4, cols: 3 }, toggles: [{ r: 1, c: 0, collapsed: true }, { r: 2, c: 0, collapsed: true }] });
    m.reply = { headers: [header(closed)], changed: [text(2, 1, "North total"), gone(2, 2), { ...num(2, 3, "2100"), f: "2,100" }, text(3, 1, "South total"), gone(3, 2), { ...num(3, 3, "1520"), f: "1,520" }, text(4, 1, "Grand total"), { ...num(4, 3, "3620"), f: "3,620" }, gone(5, 1), gone(5, 3), gone(6, 1), gone(6, 3)] };
    await click(page, 2, 1, 10);
    await expect.poll(() => shown(page, 2, 1)).toBe("▸ North total");
    expect(m.ops).toEqual([[{ op: "pivot_toggle", id: "p1", at: { r: 1, c: 0 } }]]);
    await shot(page, "collapsed");
    await page.keyboard.press("Enter");
    await expect.poll(() => m.ops.length).toBe(2);
    await expect(notice(page)).toHaveText("");
  });
});
