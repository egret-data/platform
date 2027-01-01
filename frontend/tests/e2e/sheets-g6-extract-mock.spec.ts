import { expect, test, type Page } from "@playwright/test";
import { settled } from "./settled";
import type { ExtractPreview, ExtractPreviewRequest } from "../../src/api/generated/model";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS, type Reply } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * Plan G6 T7: Extract to cells, Update extract and Explode table on the workbook page, over a mock API. Opt-in:
 * EGRET_E2E_SHEETS_G6_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G6_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";
const AUDIENCE = "Everyone who can open this workbook will see these values, even if they cannot open the table.";

/** The dialog fades in, and a button changes colour when it comes on: waits until nothing on the page is still moving. */
const still = (page: Page) => page.evaluate(async () => void (await Promise.all(document.getAnimations().filter((a) => a.effect?.getTiming().iterations !== Infinity).map((a) => a.finished.catch(() => undefined)))));
const shot = async (page: Page, name: string) => {
  if (!SHOTS) return;
  await still(page);
  await page.screenshot({ path: `${SHOTS}/g6-t7-${name}.png` });
};

interface Scene {
  server: FakeSheetsServer;
  previews: ExtractPreviewRequest[];
  /** Answers one preview; the default is what a table of 1,200 rows gives. */
  preview: Partial<ExtractPreview>;
  /** Answers the next cells request instead of the server. */
  refuse: Reply | null;
}

async function workbook(page: Page, { perms = ["sheet:read", "sheet:write", "sheet:manage", "sheet:export", "workspace:read"], theme = "light", ...over }: { perms?: string[]; theme?: "light" | "dark"; preview?: Partial<ExtractPreview> } = {}): Promise<Scene> {
  const server = new FakeSheetsServer();
  server.total = 1200;
  const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [{ type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 8, cols: 3 }, source }] }] } };
  server.sheetSnapshot = { rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [], extracts: [{ id: "x1", object: "o1", range: { r0: 0, c0: 6, r1: 9, c1: 7 }, header: true, columns: ["order_id"], at: "2026-12-26T00:00:00Z" }] };
  server.sheetOpsInverse = [{ op: "clear", range: { r0: 2, c0: 5, r1: 9, c1: 9 }, what: "all" }];
  const scene: Scene = { server, previews: [], preview: over.preview ?? {}, refuse: null };
  let held = false;
  const me = { user: { id: "u1", name: "Ada" }, you: true, this_client: true };
  const state = () => ({ status: held ? "held" : "free", holder: held ? me : null, remaining_ms: null, idle_ms: null, handover: null, requests: [], can: { edit: true, take_over: false, comment: false }, rev: 3, version: 3, layout_rev: 0, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "ada@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: perms }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path === `${WB_URL}/edit/start`) {
      held = true;
      return json({ lease_id: "lease-1", renew_every_ms: 15_000, state: state() });
    }
    if (path.startsWith(`${WB_URL}/edit`)) return json(state());
    if (path === `${WB_URL}/tabs/s1/extract/preview`) {
      const ask = req.postDataJSON() as ExtractPreviewRequest;
      scene.previews.push(ask);
      const at = ask.at ?? { r: 2, c: 1 };
      const answer: ExtractPreview = { review: `rv${scene.previews.length}`, rows: 1200, columns: 5, cells: 6005, max_cells: 100_000, range: { r0: at.r, c0: at.c, r1: at.r + 1200, c1: at.c + 4 }, masked: [], unknown: [], blocked_by: null, used_by: [], ...scene.preview };
      return json(answer);
    }
    if (path === `${WB_URL}/tabs/s1/cells` && scene.refuse !== null) {
      server.sheetOps.push({ tab: "s1", ifMatch: null, body: req.postDataJSON() });
      const reply = scene.refuse;
      scene.refuse = null;
      return json(reply.body, reply.status);
    }
    const reply = server.handle(req.method(), path, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  await page.goto(`${BASE}/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-object-id="o1"]')).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('[data-name="table-row-count"]')).toHaveText("1,200 rows");
  return scene;
}

const ops = (s: Scene) => s.server.sheetOps.flatMap((o) => (o.body as { ops: Record<string, unknown>[] }).ops);
const sheet = (page: Page) => page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first();
const cell = async (page: Page, row: number, col: number) => {
  const b = (await sheet(page).boundingBox())!;
  await page.mouse.click(b.x + 46 + col * 120 + 30, b.y + 24 + row * 21 + 10);
};
const inGrid = (page: Page) => page.evaluate(() => document.activeElement?.closest('[data-name="sheet-tab-grid"]') !== null && document.activeElement?.closest("[data-object-id]") === null);
/** The lowest contrast of the text in the dialog against what is painted behind it. */
const lowestContrast = async (page: Page) => {
  await still(page);
  return page.getByRole("dialog").evaluate((dialog) => {
    const canvas = Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).getContext("2d", { willReadFrequently: true })!;
    const rgba = (colour: string, under: number[]) => {
      canvas.fillStyle = `rgb(${under.join(" ")})`;
      canvas.fillRect(0, 0, 1, 1);
      canvas.fillStyle = colour;
      canvas.fillRect(0, 0, 1, 1);
      return [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3);
    };
    const light = (c: number[]) => c.map((v) => (v / 255 <= 0.03928 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4)).reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i]!, 0);
    const seen: [number, string][] = [];
    for (const el of dialog.querySelectorAll<HTMLElement>("*")) {
      const text = [...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent!.trim()).join("");
      if (text === "" || el.closest(":disabled") !== null || el.classList.contains("sr-only")) continue;
      const stack: string[] = [];
      for (let e: HTMLElement | null = el; e !== null; e = e.parentElement) stack.unshift(getComputedStyle(e).backgroundColor);
      const behind = stack.reduce((under, colour) => rgba(colour, under), [255, 255, 255]);
      const [a, b] = [light(rgba(getComputedStyle(el).color, behind)), light(behind)];
      seen.push([(Math.max(a!, b!) + 0.05) / (Math.min(a!, b!) + 0.05), text]);
    }
    return seen.sort((x, y) => x[0] - y[0])[0]!;
  });
};

test.describe("Sheets G6 extract and explode (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G6_MOCK=1");
  test.describe.configure({ timeout: 60_000 });
  test.use({ actionTimeout: 5_000 });

  for (const theme of ["light", "dark"] as const) {
    test(`${theme}: extract from the table's caption, then undo`, async ({ page }) => {
      await page.clock.install();
      const scene = await workbook(page, { theme, preview: { masked: ["status"], unknown: ["paid"] } });
      await page.locator('[data-name="table-caption"]').click({ button: "right", position: { x: 30, y: 8 } });
      await shot(page, `${theme}-table-menu`);
      await page.getByRole("menuitem", { name: "Extract to cells…" }).click();
      const dialog = page.getByRole("dialog", { name: "Extract Orders to cells" });
      await expect(dialog).toContainText(AUDIENCE);
      await expect(dialog.getByRole("textbox", { name: "First cell" })).toHaveValue("F3");
      await expect(dialog).toContainText("1,200 rows and 5 columns. Rows you cannot see are not included.");
      await expect(dialog).toContainText("Left out because they are masked for you: status.");
      const send = dialog.getByRole("button", { name: "Extract" });
      await expect(send).toBeDisabled();
      await dialog.getByRole("checkbox", { name: /cannot tell whether these columns are masked: paid/ }).click();
      await expect(send).toBeEnabled();
      const [ratio, text] = await lowestContrast(page);
      expect(ratio, `contrast of "${text}"`).toBeGreaterThanOrEqual(4.5);
      await shot(page, `${theme}-extract`);
      // refused once: said beside the field, not sent again
      scene.refuse = { status: 409, body: { error: "F3:J1203 is not empty. Choose another cell or clear it first.", code: "extract_target_not_empty" } };
      await send.click();
      await expect(dialog.getByRole("textbox", { name: "First cell" })).toHaveAccessibleDescription("F3:J1203 is not empty. Choose another cell or clear it first.");
      await expect(dialog.getByRole("textbox", { name: "First cell" })).toBeFocused();
      await shot(page, `${theme}-refused`);
      // A refusal is not sent again, now or on a timer.
      await page.clock.runFor(30_000);
      await settled(page);
      expect(ops(scene)).toHaveLength(1);
      await dialog.getByRole("textbox", { name: "First cell" }).fill("H3");
      await dialog.getByRole("checkbox", { name: /cannot tell/ }).click();
      await send.dblclick();
      await expect(dialog).toBeHidden();
      expect(ops(scene)).toHaveLength(2);
      expect(ops(scene)[1]).toMatchObject({ op: "extract", object: "o1", at: { r: 2, c: 7 }, skip_columns: ["status"], accept_unknown: ["paid"] });
      await expect.poll(() => inGrid(page)).toBe(true);
      await page.keyboard.press("ControlOrMeta+z");
      await expect.poll(() => ops(scene).at(-1)).toMatchObject({ op: "clear" });
    });

    test(`${theme}: explode from the Data menu`, async ({ page }) => {
      const scene = await workbook(page, { theme, preview: { masked: ["status"], used_by: ["Plan!B20", "Sales by day"] } });
      await page.getByRole("menuitem", { name: "Data", exact: true }).click();
      await page.getByRole("menuitem", { name: "Explode table…" }).click();
      const dialog = page.getByRole("dialog", { name: "Explode Orders" });
      await expect(dialog).toContainText(AUDIENCE);
      await expect(dialog).toContainText("The table is removed and will no longer refresh.");
      await expect(dialog).toContainText("These will stop working: Plan!B20, Sales by day.");
      const send = dialog.getByRole("button", { name: "Explode table" });
      await expect(send).toBeDisabled();
      await dialog.getByRole("checkbox", { name: "Remove the table although these columns are left out" }).click();
      const [ratio, text] = await lowestContrast(page);
      expect(ratio, `contrast of "${text}"`).toBeGreaterThanOrEqual(4.5);
      await shot(page, `${theme}-explode`);
      await send.click();
      await expect(dialog).toBeHidden();
      expect(ops(scene)).toMatchObject([{ op: "explode", object: "o1", skip_columns: ["status"] }]);
    });
  }

  test("the block of the selected cell is updated, and only there", async ({ page }) => {
    const scene = await workbook(page);
    await cell(page, 15, 0);
    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    await expect(page.getByRole("menuitem", { name: "Update extract…" })).toHaveAttribute("aria-disabled", "true");
    await page.keyboard.press("Escape");
    await cell(page, 1, 6);
    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    await page.getByRole("menuitem", { name: "Update extract…" }).click();
    const dialog = page.getByRole("dialog", { name: "Update the cells from Orders" });
    await expect(dialog).toContainText("The block keeps its own columns");
    await expect(dialog.getByRole("button", { name: "Update" })).toBeEnabled();
    await shot(page, "light-update");
    await dialog.getByRole("button", { name: "Update" }).click();
    await expect(dialog).toBeHidden();
    expect(ops(scene)).toMatchObject([{ op: "extract_update", id: "x1" }]);
  });

  test("keyboard only: open, choose the cell, send, and type on in the sheet", async ({ page }) => {
    const scene = await workbook(page);
    await page.getByRole("menuitem", { name: "File", exact: true }).focus();
    for (let i = 0; i < 5; i++) await page.keyboard.press("ArrowRight");
    await expect(page.getByRole("menuitem", { name: "Data", exact: true })).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menu", { name: "Data" })).toBeVisible();
    await page.keyboard.type("ext");
    await expect(page.getByRole("menuitem", { name: "Extract to cells…" })).toBeFocused();
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog", { name: "Extract Orders to cells" });
    const target = dialog.getByRole("textbox", { name: "First cell" });
    for (let i = 0; i < 6 && !(await target.evaluate((e) => e === document.activeElement)); i++) await page.keyboard.press("Tab");
    await expect(target).toBeFocused();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("A20");
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await expect(dialog.getByRole("checkbox", { name: "Keep a link so I can update it" })).toBeFocused();
    await page.keyboard.press("Space");
    const send = dialog.getByRole("button", { name: "Extract" });
    await expect(send).toBeEnabled();
    await expect.poll(() => scene.previews.at(-1)?.at).toEqual({ r: 19, c: 0 });
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await expect(send).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(dialog).toBeHidden();
    expect(ops(scene)).toMatchObject([{ op: "extract", at: { r: 19, c: 0 }, link: true }]);
    await expect.poll(() => inGrid(page)).toBe(true);
    await page.keyboard.type("on");
    await page.keyboard.press("Enter");
    await expect.poll(() => ops(scene).at(-1)).toMatchObject({ op: "set", input: "on" });
  });

  test("390 px: the table menu has only the downloads, and the Data menu says why", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const scene = await workbook(page);
    const tableMenu = async () => {
      const menu = page.getByRole("menu");
      await expect(menu).toBeVisible();
      await expect(menu.getByRole("menuitem")).toHaveText(["Download as CSV", "Download as Excel (.xlsx)"]);
      await page.keyboard.press("Escape");
      await expect(page.getByRole("menu")).toHaveCount(0);
    };
    await expect(page.getByRole("button", { name: "Actions for Orders" })).toHaveCount(1);
    await page.locator('[data-name="table-caption"]').click({ button: "right", position: { x: 20, y: 8 } });
    await tableMenu();
    const data = page.getByRole("menuitem", { name: "Data", exact: true });
    await data.click();
    for (const name of ["Extract to cells…", "Explode table…"]) {
      const item = page.getByRole("menuitem", { name });
      await expect(item).toHaveAccessibleDescription("Open this workbook on a wider screen to do this");
      // off for assistive tech, still there for a pointer
      await item.click({ force: true });
    }
    await shot(page, "390");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    expect(scene.previews).toEqual([]);
  });

  test("without the export right every way in says why", async ({ page }) => {
    const scene = await workbook(page, { perms: ["sheet:read", "sheet:write", "workspace:read"] });
    await page.getByRole("button", { name: "Actions for Orders" }).click();
    await expect(page.getByRole("menuitem", { name: "Extract to cells…" })).toHaveAccessibleDescription(/Ask a workspace admin for export access/);
    await shot(page, "light-no-right");
    await page.getByRole("menuitem", { name: "Extract to cells…" }).click({ force: true });
    await expect(page.getByRole("dialog")).toHaveCount(0);
    expect(scene.previews).toEqual([]);
  });
});
