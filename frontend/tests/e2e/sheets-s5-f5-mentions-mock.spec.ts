import { test, expect, type Page } from "@playwright/test";
import type { CommentThread, SheetTab } from "../../src/api/generated/model";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import { workbook } from "../../src/test/sheetsFixtures";

/**
 * S5 F5: the mention picker in the comment box, the mentions list on the Sheets page and the `?comment=` link,
 * in a real browser against the in-memory sheets server with the comment, candidate and mention routes mocked here
 * (the real routes are 501 until B5).
 * Opt-in: EGRET_E2E_SHEETS_S5_MENTIONS_MOCK=1 with Vite on EGRET_E2E_BASE_URL. PNGs go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S5_MENTIONS_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

const TAB = "t3";
const LAN = { id: "11111111-1111-4111-8111-111111111111", name: "Lan Pham", hint: "lan.p" };
const LAM = { id: "22222222-2222-4222-8222-222222222222", name: "Lam <b>Do</b>", hint: null };
const THREAD = "th-linked";

function state() {
  return {
    status: "free", holder: null, remaining_ms: null, idle_ms: null, handover: null, requests: [],
    can: { edit: true, take_over: false, comment: true }, rev: 3, version: 3, layout_rev: 1, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000,
  };
}

function linked(resolved = false): CommentThread {
  return {
    id: THREAD,
    anchor: { kind: "cell", tab: TAB, r: 3, c: 1, column: null, row: null, detached: null },
    resolved: resolved ? { by: { id: "u3", name: "Minh" }, at: "2026-12-25T10:00:00Z" } : null,
    comments: [{
      id: "c-linked", author: { id: LAN.id, name: LAN.name }, body: `@[00000000-0000-4000-8000-000000000001] can you check B4?`, mentions: [{ id: "00000000-0000-4000-8000-000000000001", name: "Ada" }],
      created_at: "2026-12-25T09:00:00Z", edited_at: null, deleted: false, can: { edit: false, delete: false },
    }],
    can: { reply: true, resolve: true },
    created_at: "2026-12-25T09:00:00Z",
    last_at: "2026-12-25T09:30:00Z",
  };
}

/** `owner` created the workbook and holds sheet:manage; `manage: false` takes the permission away. */
type Mode = { owner?: boolean; manage?: boolean; candidates?: "ok" | 501; thread?: "ok" | "resolved" | 404 | 403; mentions?: "ok" | 501 };

async function mockApi(page: Page, server: FakeSheetsServer, mode: Mode) {
  const posted: { path: string; body: unknown }[] = [];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    const notImplemented = () => json({ error: "Not implemented", code: "not_implemented" }, 501);
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "workspace:read", ...((mode.manage ?? mode.owner) ? ["sheet:manage"] : [])] }]);
    }
    if (path.startsWith(`/api/ws/${WS}/objects/sheet/`)) return json([]);
    if (path === `/api/v1/ws/${WS}/sheets/mentions/read`) {
      posted.push({ path, body: req.postDataJSON() });
      return route.fulfill({ status: 204 });
    }
    if (path === `/api/v1/ws/${WS}/sheets/mentions`) {
      if (mode.mentions === 501) return notImplemented();
      return json({
        mentions: [
          { comment: "c-linked", thread: THREAD, workbook: { id: WORKBOOK, name: "Revenue 2026" }, author: { id: LAN.id, name: LAN.name }, at: "2026-12-24T22:00:00Z", read: false },
          { comment: "c-old", thread: "th-old", workbook: { id: WORKBOOK, name: "Revenue 2026" }, author: { id: "u3", name: "Minh" }, at: "2026-12-23T09:00:00Z", read: true },
        ],
        next: null,
        unread_count: 1,
      });
    }
    if (path === `/api/v1/ws/${WS}/sheets` && req.method() === "GET") {
      return json({ items: url.searchParams.get("trash") === "true" ? [] : [workbook({ id: WORKBOOK, name: "Revenue 2026", created_by: "u1" })] });
    }
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path.startsWith(`${WB_URL}/edit`)) return json(state());
    if (path === `${WB_URL}/mention-candidates`) {
      if (mode.candidates === 501) return notImplemented();
      const q = (url.searchParams.get("q") ?? "").toLowerCase();
      return json({ people: [LAN, LAM].filter((p) => p.name.toLowerCase().startsWith(q)) });
    }
    if (path === `${WB_URL}/comments/${THREAD}`) {
      if (mode.thread === 404) return json({ error: "Not found", code: "not_found" }, 404);
      if (mode.thread === 403) return json({ error: "Forbidden", code: "forbidden" }, 403);
      return json(linked(mode.thread === "resolved"));
    }
    if (path.startsWith(`${WB_URL}/comments`)) {
      if (req.method() === "GET") {
        const resolved = url.searchParams.get("status") === "resolved";
        const open = mode.thread === "ok" ? [linked()] : [];
        return json({ threads: resolved ? [] : open, next: null, open_count: open.length });
      }
      if (req.method() === "POST" && path === `${WB_URL}/comments`) {
        const body = req.postDataJSON() as { anchor: CommentThread["anchor"]; body: string; mentions: string[] };
        posted.push({ path, body });
        return json({ ...linked(), id: "th-new", anchor: { ...linked().anchor, ...body.anchor }, comments: [{ ...linked().comments[0], id: "c-new", author: { id: "u1", name: "Ada" }, body: body.body, mentions: [LAN, LAM].filter((p) => body.mentions.includes(p.id)).map(({ id, name }) => ({ id, name })) }] }, 201);
      }
    }
    if (path === WB_URL && req.method() === "GET" && !mode.owner) {
      const reply = server.handle("GET", path, undefined, new Headers(req.headers()));
      return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: JSON.stringify({ ...(reply.body as object), created_by: "u9" }) });
    }
    const reply = server.handle(req.method(), `${path}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  return { posted };
}

async function setup(page: Page, mode: Mode, theme: "light" | "dark", width: number) {
  const server = new FakeSheetsServer();
  server.workbook.doc.tabs!.push({ key: TAB, name: "Plan", kind: "sheet" } satisfies SheetTab);
  server.workbook.doc.active_tab = TAB;
  const api = await mockApi(page, server, mode);
  await page.setViewportSize({ width, height: width === 390 ? 844 : 800 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  return api;
}

async function openScreen(page: Page, mode: Mode, theme: "light" | "dark" = "light", width = 1280, query = "") {
  const api = await setup(page, mode, theme, width);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}${query}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(600);
  return api;
}

async function shot(page: Page, options: { path: string }) {
  await page.mouse.move(1, 1);
  await page.waitForTimeout(150);
  await page.screenshot(options);
}

async function selectCell(page: Page, r: number, c: number) {
  const name = page.getByRole("textbox", { name: "Name box" });
  await name.click();
  await name.fill(`${String.fromCharCode(65 + c)}${r + 1}`);
  await name.press("Enter");
  await expect(name).toHaveValue(`${String.fromCharCode(65 + c)}${r + 1}`);
}

test.describe("S5 F5 mentions, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S5_MENTIONS_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 390] as const) {
      test(`picker, share link and sending a mention: ${theme}, ${width}px`, async ({ page }) => {
        const api = await openScreen(page, { owner: true }, theme, width);
        await selectCell(page, 5, 2);
        await page.keyboard.press("Control+Alt+m");
        const box = page.getByRole("textbox", { name: "Comment on Plan!C6" });
        await expect(box).toBeFocused();
        await box.pressSequentially("Ask @la");
        const list = page.getByRole("listbox", { name: "People to mention" });
        await expect(list.getByRole("option")).toHaveCount(2);
        // Names are text: the markup in a name shows as typed, nothing is bolded.
        await expect(list.getByRole("option", { name: /Lam <b>Do<\/b>/ })).toBeVisible();
        await expect(list.locator("b")).toHaveCount(0);
        await expect(page.getByRole("button", { name: "Not here? Share the workbook" })).toBeVisible();
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-mentions-picker-${theme}-${width}.png` });

        await page.keyboard.press("ArrowDown");
        await expect(box).toHaveAttribute("aria-activedescendant", /.+/);
        await page.keyboard.press("ArrowUp");
        await page.keyboard.press("Enter");
        await expect(box).toHaveValue("Ask @Lan Pham ");
        await expect(list).toHaveCount(0);
        await box.pressSequentially("please");
        await page.keyboard.press("Control+Enter");
        await expect(box).toHaveValue("");
        expect(api.posted).toEqual([{ path: `${WB_URL}/comments`, body: { rev: 3, anchor: { kind: "cell", tab: TAB, r: 5, c: 2 }, body: `Ask @[${LAN.id}] please`, mentions: [LAN.id] } }]);
        await expect(page.locator('[data-name="comment-thread"]').getByText("@Lan Pham")).toBeVisible();
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-mentions-sent-${theme}-${width}.png` });

        await box.pressSequentially("@la");
        await page.getByRole("button", { name: "Not here? Share the workbook" }).click();
        await expect(page.getByRole("dialog")).toBeVisible();
        await expect(page.getByRole("dialog")).toContainText("workbook");
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-mentions-share-${theme}-${width}.png` });
      });

      test(`mentions list on the Sheets page: ${theme}, ${width}px`, async ({ page }) => {
        const api = await setup(page, { owner: true, thread: "ok" }, theme, width);
        await page.goto(`/explore/${WS}/sheets`);
        const button = page.getByRole("button", { name: "Mentions, 1 unread" });
        await expect(button).toBeVisible();
        await button.click();
        const unread = page.getByRole("link", { name: "Unread: Lan Pham mentioned you in Revenue 2026" });
        await expect(unread).toBeVisible();
        // Author, workbook and time only: no comment text, no cell.
        await expect(page.getByText(/can you check/)).toHaveCount(0);
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-mentions-list-${theme}-${width}.png` });

        await unread.click();
        await expect(page).toHaveURL(new RegExp(`/explore/${WS}/sheets/${WORKBOOK}\\?comment=${THREAD}$`));
        expect(api.posted).toEqual([{ path: `/api/v1/ws/${WS}/sheets/mentions/read`, body: { comments: ["c-linked"] } }]);
        const article = page.locator(`[data-thread-id="${THREAD}"]`);
        await expect(article).toBeFocused();
        await expect(page.getByRole("button", { name: /^Open \(/ })).toHaveAttribute("aria-pressed", "true");
        if (SHOTS) await shot(page, { path: `${SHOTS}/s5-mentions-deep-link-${theme}-${width}.png` });
      });
    }
  }

  for (const status of [404, 403] as const) {
    test(`a link to a thread that answers ${status} shows only the sentence`, async ({ page }) => {
      await setup(page, { owner: true, thread: status }, "light", 1280);
      await page.goto(`/explore/${WS}/sheets/${WORKBOOK}?comment=${THREAD}`);
      await expect(page.getByRole("alert")).toHaveText("This comment is on a row you cannot see or that no longer exists.");
      await expect(page.getByRole("textbox", { name: "Workbook name" })).toHaveCount(0);
      await expect(page.locator('[data-name="sheet-tab-grid"]')).toHaveCount(0);
      if (SHOTS && status === 404) await shot(page, { path: `${SHOTS}/s5-mentions-gone-light-1280.png` });
    });
  }

  test("a resolved linked thread opens under Resolved", async ({ page }) => {
    await openScreen(page, { owner: true, thread: "resolved" }, "light", 1280, `?comment=${THREAD}`);
    await expect(page.locator(`[data-thread-id="${THREAD}"]`)).toBeFocused();
    await expect(page.getByRole("button", { name: "Resolved" })).toHaveAttribute("aria-pressed", "true");
  });

  for (const [who, mode] of [["an editor", { owner: false }], ["the creator without sheet:manage", { owner: true, manage: false }]] as const) {
    test(`no share link for someone who may not share: ${who}`, async ({ page }) => {
      await openScreen(page, mode);
      await selectCell(page, 1, 1);
      await page.keyboard.press("Control+Alt+m");
      await page.getByRole("textbox", { name: "Comment on Plan!B2" }).pressSequentially("@la");
      await expect(page.getByRole("listbox", { name: "People to mention" }).getByRole("option")).toHaveCount(2);
      await expect(page.getByRole("button", { name: "Not here? Share the workbook" })).toHaveCount(0);
    });
  }

  test("501 candidates and mentions hide the feature without errors", async ({ page }) => {
    await openScreen(page, { owner: true, candidates: 501, mentions: 501 });
    await selectCell(page, 1, 1);
    await page.keyboard.press("Control+Alt+m");
    const box = page.getByRole("textbox", { name: "Comment on Plan!B2" });
    await box.pressSequentially("Hi @la");
    await page.waitForTimeout(400);
    await expect(page.getByRole("listbox")).toHaveCount(0);
    await expect(box).not.toHaveAttribute("aria-autocomplete", "list");
    await expect(page.getByRole("alert")).toHaveCount(0);
    await page.goto(`/explore/${WS}/sheets`);
    await expect(page.getByRole("link", { name: "Revenue 2026" }).first()).toBeVisible();
    await expect(page.getByRole("button", { name: /^Mentions/ })).toHaveCount(0);
  });
});
