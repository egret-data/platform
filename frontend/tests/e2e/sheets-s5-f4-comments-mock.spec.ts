import { test, expect, type Page } from "@playwright/test";
import type { CommentThread, SheetTab } from "../../src/api/generated/model";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * S5 F4: the comments pane, the cell and row markers and the comment box, in a real browser against the in-memory
 * sheets server with the comment and edit routes mocked here (the real comment routes are 501 until B5).
 * Opt-in: EGRET_E2E_SHEETS_S5_COMMENTS_MOCK=1 with Vite on EGRET_E2E_BASE_URL. PNGs go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S5_COMMENTS_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

const TAB = "t3";
const LAN = { id: "u2", name: "Lan" };
const MINH = { id: "u3", name: "Minh" };
const GUTTER = 46;
const HEADER = 24;
const ROW = 21;

function state(comment: boolean, heldByLan = false) {
  return {
    status: heldByLan ? "held" : "free", holder: heldByLan ? { user: LAN, you: false, this_client: false } : null, remaining_ms: null, idle_ms: null, handover: null, requests: [],
    can: { edit: true, take_over: false, comment }, rev: 3, version: 3, layout_rev: 1, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000,
  };
}

let seq = 0;
function thread(anchor: Partial<CommentThread["anchor"]>, bodies: [typeof LAN, string][], resolved: CommentThread["resolved"] = null): CommentThread {
  seq += 1;
  return {
    id: `th${seq}`,
    anchor: { kind: "cell", tab: TAB, r: 1, c: 1, column: null, row: null, detached: null, ...anchor },
    resolved,
    comments: bodies.map(([author, body], i) => ({
      id: `c${seq}-${i}`, author, body, mentions: [], created_at: "2026-12-25T09:00:00Z", edited_at: null, deleted: false, can: { edit: author.id === "u1", delete: author.id === "u1" },
    })),
    can: { reply: true, resolve: true },
    created_at: "2026-12-25T09:00:00Z",
    last_at: "2026-12-25T09:30:00Z",
  };
}

function seedThreads() {
  const open = [
    thread({ r: 1, c: 1 }, [[LAN, "Is this total before or after tax? See https://example.com/tax-rules."], [MINH, "Before tax. I will add a note."]]),
    thread({ kind: "row", r: 4, c: null }, [[MINH, "This whole row is a duplicate of row 3."]]),
    thread({ r: 7, c: 2, detached: "line_deleted" }, [[LAN, "Was this number checked?"]]),
    thread({ r: 2, c: 3 }, [[LAN, '<img src=x onerror=alert(1)> javascript:alert(1) Supercalifragilisticexpialidociousandsomemorelettersthatneverbreak']]),
  ];
  const resolved = [thread({ r: 9, c: 0 }, [[MINH, "Fixed the date format."]], { by: LAN, at: "2026-12-25T10:00:00Z" })];
  return { open, resolved };
}

type Mode = { comments: "ok" | 501; canComment: boolean; empty?: boolean; createError?: { status: number; code: string }; heldByLan?: boolean };

async function mockApi(page: Page, server: FakeSheetsServer, mode: Mode) {
  const threads = mode.empty ? { open: [], resolved: [] } : seedThreads();
  const posted: unknown[] = [];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "workspace:read"] }]);
    }
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path.startsWith(`${WB_URL}/edit`)) return json(state(mode.canComment, mode.heldByLan));
    if (path.startsWith(`${WB_URL}/comments`)) {
      if (mode.comments === 501) return json({ error: "Not implemented", code: "not_implemented" }, 501);
      if (req.method() === "GET") {
        const list = url.searchParams.get("status") === "resolved" ? threads.resolved : threads.open;
        return json({ threads: list, next: null, open_count: threads.open.length });
      }
      if (req.method() === "POST" && path === `${WB_URL}/comments`) {
        posted.push(req.postDataJSON());
        if (mode.createError) return json({ error: "refused", code: mode.createError.code }, mode.createError.status);
        const body = req.postDataJSON() as { anchor: CommentThread["anchor"]; body: string };
        const t = thread(body.anchor, [[{ id: "u1", name: "Ada" }, body.body]]);
        threads.open.unshift(t);
        return json(t, 201);
      }
    }
    const reply = server.handle(req.method(), `${path}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  return { posted };
}

async function openScreen(page: Page, mode: Mode, theme: "light" | "dark" = "light", width = 1280) {
  const server = new FakeSheetsServer();
  server.workbook.doc.tabs!.push({ key: TAB, name: "Plan", kind: "sheet" } satisfies SheetTab);
  server.workbook.doc.active_tab = TAB;
  const api = await mockApi(page, server, mode);
  await page.setViewportSize({ width, height: width === 390 ? 844 : 800 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(600);
  return api;
}

/** A screenshot with the pointer parked off the pane, so no hover highlight reads as a state. */
async function shot(page: Page, options: { path: string }) {
  await page.mouse.move(1, 1);
  await page.waitForTimeout(150);
  await page.screenshot(options);
}

type Box = { x: number; y: number; width: number; height: number };
const apart = (a: Box, b: Box) => a.x + a.width <= b.x || b.x + b.width <= a.x || a.y + a.height <= b.y || b.y + b.height <= a.y;

/** The Comments button sits in the title row, at its right end, clear of the menu bar, the toolbar and the edit bar. */
async function expectToggleInTitleRow(page: Page) {
  const row = page.locator('[data-name="title-row"]');
  const toggle = row.getByRole("button", { name: /^Comments, / });
  await expect(toggle).toBeVisible();
  const r = (await row.boundingBox())!;
  const t = (await toggle.boundingBox())!;
  expect(Math.abs(r.x + r.width - (t.x + t.width))).toBeLessThanOrEqual(1);
  expect(t.x).toBeGreaterThanOrEqual(0);
  expect(t.x + t.width).toBeLessThanOrEqual(page.viewportSize()!.width);
  // One line: the button is level with the workbook name, not wrapped under it.
  const name = (await page.getByRole("textbox", { name: "Workbook name" }).boundingBox())!;
  expect(Math.abs(t.y + t.height / 2 - (name.y + name.height / 2))).toBeLessThanOrEqual(2);
  for (const other of ['[data-name="shell-bars"]', '[data-name="edit-bar"]']) {
    const o = page.locator(other);
    if ((await o.count()) > 0) expect(apart(t, (await o.boundingBox())!)).toBe(true);
  }
}

/** Selects a cell through the Name box: no column widths to guess, and the grid takes the key focus back. */
async function selectCell(page: Page, r: number, c: number) {
  const name = page.getByRole("textbox", { name: "Name box" });
  await name.click();
  await name.fill(`${String.fromCharCode(65 + c)}${r + 1}`);
  await name.press("Enter");
  await expect(name).toHaveValue(`${String.fromCharCode(65 + c)}${r + 1}`);
}

test.describe("S5 F4 comments, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S5_COMMENTS_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 390] as const) {
      test(`pane, markers, box, resolved and detached: ${theme}, ${width}px`, async ({ page }) => {
        const api = await openScreen(page, { comments: "ok", canComment: true }, theme, width);
        const toggle = page.getByRole("button", { name: "Comments, 4 open" });
        await expect(toggle).toBeVisible();
        await expectToggleInTitleRow(page);
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-comments-markers-${theme}-${width}.png` });

        await selectCell(page, 5, 2);
        await page.keyboard.press("Control+Alt+m");
        const box = page.getByRole("textbox", { name: "Comment on Plan!C6" });
        await expect(box).toBeFocused();
        await box.pressSequentially("Please double-check this against the invoice.");
        // The place shows above the box and stays on C6 while another cell is selected.
        await expect(page.locator('[data-name="comment-place"]')).toHaveText("On Plan!C6");
        // At 390 px the pane covers the grid, so a new selection only happens at 1280.
        if (width === 1280) {
          await selectCell(page, 1, 1);
          await expect(box).toHaveValue("Please double-check this against the invoice.");
          await expect(page.locator('[data-name="comment-place"]')).toHaveText("On Plan!C6");
        }
        // Hostile text renders as text: no image, no javascript: link, the long word wraps inside the pane.
        await expect(page.getByText(/<img src=x onerror=alert\(1\)>/)).toBeVisible();
        await expect(page.locator('a[href^="javascript:"]')).toHaveCount(0);
        await expect(page.locator('a[href="https://example.com/tax-rules"]')).toHaveAttribute("rel", "noopener noreferrer");
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-comments-pane-box-${theme}-${width}.png` });

        await page.getByRole("button", { name: "Comment", exact: true }).click();
        // Sent: the box is empty and follows the selection again.
        await expect(page.getByRole("textbox", { name: width === 1280 ? "Comment on Plan!B2" : "Comment on Plan!C6" })).toHaveValue("");
        expect(api.posted).toEqual([{ rev: 3, anchor: { kind: "cell", tab: TAB, r: 5, c: 2 }, body: "Please double-check this against the invoice.", mentions: [] }]);
        await expect(page.getByRole("button", { name: "Comments, 5 open" })).toBeVisible();

        await page.getByRole("button", { name: "Resolved" }).click();
        await expect(page.getByText("Fixed the date format.")).toBeVisible();
        await expect(page.getByText("Resolved by Lan")).toBeVisible();
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-comments-resolved-${theme}-${width}.png` });

        await page.getByRole("button", { name: /^Detached/ }).click();
        await expect(page.getByText("Cell deleted (was C8)")).toBeVisible();
        await expect(page.getByRole("button", { name: /^Detached/ })).toHaveAttribute("aria-pressed", "true");
        await expect(page.getByRole("button", { name: "Resolved" })).toHaveAttribute("aria-pressed", "false");
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-comments-detached-${theme}-${width}.png` });
      });
    }
  }

  for (const width of [1280, 390] as const) {
    test(`the Comments button stays clear of the edit bar: ${width}px`, async ({ page }) => {
      await openScreen(page, { comments: "ok", canComment: true, heldByLan: true }, "light", width);
      await expect(page.locator('[data-name="edit-bar"]')).toContainText("Lan is editing");
      await expectToggleInTitleRow(page);
      if (SHOTS) await shot(page, { path: `${SHOTS}/s5-comments-title-row-edit-bar-light-${width}.png` });
    });
  }

  test("the row header menu adds a comment on the row", async ({ page }) => {
    const api = await openScreen(page, { comments: "ok", canComment: true });
    const grid = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
    await page.mouse.click(grid.x + GUTTER / 2, grid.y + HEADER + 6 * ROW + ROW / 2, { button: "right" });
    await page.getByRole("menuitem", { name: "Add comment" }).click();
    const box = page.getByRole("textbox", { name: "Comment on Plan, row 7" });
    await expect(box).toBeFocused();
    await box.pressSequentially("Row note");
    await page.keyboard.press("Control+Enter");
    await expect(box).toHaveValue("");
    expect(api.posted).toEqual([{ rev: 3, anchor: { kind: "row", tab: TAB, r: 6 }, body: "Row note", mentions: [] }]);
  });

  test("a place_moved answer keeps every typed character and says to pick the cell again", async ({ page }) => {
    await openScreen(page, { comments: "ok", canComment: true, createError: { status: 409, code: "place_moved" } });
    await selectCell(page, 3, 1);
    await page.keyboard.press("Control+Alt+m");
    const box = page.getByRole("textbox", { name: "Comment on Plan!B4" });
    await box.pressSequentially("Typed text that must survive");
    await page.keyboard.press("Control+Enter");
    await expect(page.getByRole("alert")).toHaveText("The sheet changed while you were writing. Pick the cell again.");
    await expect(box).toHaveValue("Typed text that must survive");
    await selectCell(page, 4, 1);
    await expect(page.getByRole("textbox", { name: "Comment on Plan!B5" })).toHaveValue("Typed text that must survive");
  });

  test("a 501 shows no comments UI and no error", async ({ page }) => {
    await openScreen(page, { comments: 501, canComment: true });
    await expect(page.getByRole("button", { name: /^Comments/ })).toHaveCount(0);
    await expect(page.getByRole("alert")).toHaveCount(0);
    await selectCell(page, 1, 1);
    await page.keyboard.press("Control+Alt+m");
    await expect(page.getByRole("textbox", { name: /^Comment/ })).toHaveCount(0);
  });

  test("no comment permission and no threads hides everything", async ({ page }) => {
    await openScreen(page, { comments: "ok", canComment: false, empty: true });
    await expect(page.getByRole("button", { name: /^Comments/ })).toHaveCount(0);
  });
});
