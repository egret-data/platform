import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import type { SheetTab } from "../../src/api/generated/model";
import { FUNCTIONS } from "../../src/components/sheets/formula/fixtures";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * G7a formatting, how it LOOKS in a real browser on the shared in-memory Sheets mock: the Format menu (light and dark),
 * the toolbar at 390 px, the Borders popover, the colour palette, the merge confirm, and a sheet "Budget" showing
 * merges, borders, wrapped text and strikethrough painted on the canvas through `drawCell.afterGrid`. Pixels are read
 * back from the grid canvas, so a overlay that never paints fails here (the unit tests cannot see that).
 * The numbers are fixed in this file; the real-stack proof of persistence is G7a-BE.
 * Opt-in: EGRET_E2E_SHEETS_G7A_VISUAL_MOCK=1 with Vite on EGRET_E2E_BASE_URL. PNGs go to EGRET_E2E_SHOTS, never the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G7A_VISUAL_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/sheets-g7a-format-shots";

const thin = (color: string) => ({ style: "thin" as const, color });
const none = { top: null, right: null, bottom: null, left: null };
const base = { num_fmt: null, b: false, i: false, u: false, h: null };
const NAVY = "#1f3a68";
const GREEN = "#c8e6c9";
const YELLOW = "#fff59d";
const GREY = "#e0e0e0";
const STYLES = [
  { id: 0, ...base },
  { id: 1, ...base, b: true, h: "center", color: "#ffffff", fill: NAVY, size: 12 }, // title
  { id: 2, ...base, b: true, fill: GREY, borders: { ...none, bottom: { style: "thick", color: "#000000" }, top: thin("#000000"), left: thin("#000000") } }, // header
  { id: 3, ...base, borders: { top: thin("#808080"), right: thin("#808080"), bottom: thin("#808080"), left: thin("#808080") } }, // body
  { id: 4, ...base, fill: YELLOW, v: "middle", borders: { top: thin("#808080"), right: thin("#808080"), bottom: thin("#808080"), left: thin("#808080") } }, // owner (merged)
  { id: 5, ...base, color: "#c62828", borders: { top: thin("#808080"), right: thin("#808080"), bottom: thin("#808080"), left: thin("#808080") } }, // red number
  { id: 6, ...base, b: true, fill: GREEN, borders: { top: { style: "double", color: "#000000" }, right: thin("#808080"), bottom: thin("#808080"), left: thin("#808080") } }, // total
  { id: 7, ...base, wrap: "wrap", v: "top", borders: { top: thin("#808080"), right: thin("#808080"), bottom: thin("#808080"), left: thin("#808080") } }, // wrapped note
  { id: 8, ...base, strike: true, color: "#757575", borders: { top: thin("#808080"), right: thin("#808080"), bottom: thin("#808080"), left: thin("#808080") } }, // struck
];
const s = (r: number, c: number, text: string, style: number) => ({ r, c, i: text, f: text, s: style, v: { t: "s" as const, v: text } });
const n = (r: number, c: number, num: number, style: number) => ({ r, c, i: String(num), f: null, s: style, v: { t: "n" as const, v: String(num) } });
const empty = (r: number, c: number, style: number) => ({ r, c, i: null, f: null, s: style, v: { t: "null" as const } });
const CELLS = [
  s(0, 0, "Budget 2027", 1), ...[1, 2, 3, 4].map(c => empty(0, c, 1)),
  ...["Owner", "Q1", "Q2", "Q3", "Total", "Note"].map((t, c) => s(1, c, t, 2)),
  s(2, 0, "Ana", 4), empty(3, 0, 4), s(4, 0, "Binh", 4), empty(5, 0, 4),
  n(2, 1, 120, 3), n(2, 2, 135, 3), n(2, 3, 150, 3), n(2, 4, 405, 3), s(2, 5, "Includes the one-off licence renewal paid in January", 7),
  n(3, 1, 80, 3), n(3, 2, 95, 3), n(3, 3, -30, 5), n(3, 4, 145, 3), s(3, 5, "Old vendor", 8),
  n(4, 1, 200, 3), n(4, 2, 210, 3), n(4, 3, 220, 3), n(4, 4, 630, 3), s(4, 5, "Renewed", 3),
  n(5, 1, 60, 3), n(5, 2, 65, 3), n(5, 3, 70, 3), n(5, 4, 195, 3), s(5, 5, "Pending", 3),
  s(6, 0, "Total", 6), n(6, 1, 460, 6), n(6, 2, 505, 6), n(6, 3, 410, 6), n(6, 4, 1375, 6), empty(6, 5, 6),
];
const SNAPSHOT = {
  rows: 40,
  cols: 8,
  cells: CELLS,
  styles: STYLES,
  col_widths: { "0": 90, "1": 80, "2": 80, "3": 80, "4": 90, "5": 220 },
  row_heights: { "0": 30, "2": 42 },
  frozen: { rows: 0, columns: 0 },
  truncated: false,
  merges: [
    { r0: 0, c0: 0, r1: 0, c1: 4 },
    { r0: 2, c0: 0, r1: 3, c1: 0 },
    { r0: 4, c0: 0, r1: 5, c1: 0 },
  ],
};

async function mockApi(page: Page, server: FakeSheetsServer) {
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    const url = new URL(req.url());
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (url.pathname === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (url.pathname === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (url.pathname === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"] }]);
    }
    if (url.pathname.endsWith("/sheets/functions")) return json({ items: FUNCTIONS });
    if (url.pathname.endsWith("/formula/check")) return json({ ok: true, kind: "row", type: "n", refs: [], error: null });
    const reply = server.handle(req.method(), `${url.pathname}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}

function seed(): FakeSheetsServer {
  const server = new FakeSheetsServer();
  server.dataAsOf = "2026-12-20T07:45:00Z";
  server.workbook.doc.tabs!.push({ key: "t3", name: "Budget", kind: "sheet" } satisfies SheetTab);
  server.sheetSnapshot = SNAPSHOT;
  return server;
}

async function openBudget(page: Page, server: FakeSheetsServer, theme: "light" | "dark", width = 1440, height = 900) {
  await mockApi(page, server);
  await page.setViewportSize({ width, height });
  await page.addInitScript(t => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await page.getByRole("tab", { name: "Budget" }).click();
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(800);
}

async function select(page: Page, range: string) {
  const box = page.getByRole("textbox", { name: "Name box" });
  await box.click();
  await box.fill(range);
  await page.keyboard.press("Enter");
  await page.waitForTimeout(200);
}

/** Every pixel in a rectangle of the grid canvas, in canvas (CSS) pixels. */
async function pixels(page: Page, x: number, y: number, w: number, h: number): Promise<number[][]> {
  return page.evaluate(([x0, y0, w0, h0]) => {
    const canvas = document.querySelector<HTMLCanvasElement>('[data-name="sheet-tab-grid"] canvas')!;
    const k = canvas.width / canvas.getBoundingClientRect().width;
    const d = canvas.getContext("2d")!.getImageData(Math.round(x0! * k), Math.round(y0! * k), Math.round(w0! * k), Math.round(h0! * k)).data;
    const out: number[][] = [];
    for (let i = 0; i < d.length; i += 4) out.push([d[i]!, d[i + 1]!, d[i + 2]!]);
    return out;
  }, [x, y, w, h]);
}
const hex = (h: string) => [1, 3, 5].map(i => parseInt(h.slice(i, i + 2), 16));
const share = (px: number[][], want: string, tol = 24) => {
  const w = hex(want);
  return px.filter(p => p.every((v, i) => Math.abs(v - w[i]!) <= tol)).length / px.length;
};

test.describe("G7a formatting visuals (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_G7A_VISUAL_MOCK=1");
  test.setTimeout(120_000);

  test("the Budget sheet paints merges, fills, borders, wrap and strike", async ({ page }) => {
    await openBudget(page, seed(), "light");
    mkdirSync(SHOTS, { recursive: true });
    await select(page, "A1");
    await page.screenshot({ path: `${SHOTS}/sheets-format-sheet-light.png`, clip: { x: 264, y: 160, width: 700, height: 340 } });
    const canvas = page.locator('[data-name="sheet-tab-grid"] canvas').first();
    const box = (await canvas.boundingBox())!;
    expect(box.width).toBeGreaterThan(400);
    // Merged title A1:E1: navy fill across columns C..D (they are covered cells, only the merge paints them).
    const title = await pixels(page, 46 + 90 + 80 * 2 + 40, 24 + 4, 90, 6);
    expect(share(title, NAVY), "title merge fill reaches the covered cells").toBeGreaterThan(0.9);
    // Total row (row 7) green fill.
    const totalY = 24 + 30 + 21 + 42 + 21 * 3; // header + title + row 2 + wrapped row 3 + rows 4..6: where row 7 starts
    const total = await pixels(page, 46 + 90 + 6, totalY + 6, 60, 8);
    expect(share(total, GREEN), "total row fill").toBeGreaterThan(0.5);
    // The wrapped note spans two lines (its row is taller): dark text pixels on two separate bands.
    const note = await pixels(page, 46 + 90 + 80 * 3 + 90 + 4, 24 + 30 + 21 + 2, 210, 38);
    const dark = (p: number[]) => p.every(v => v < 90);
    const bands = [0, 1].map(b => note.slice(b * 19 * 210, (b + 1) * 19 * 210).filter(dark).length);
    expect(bands[0], "wrapped line one").toBeGreaterThan(20);
    expect(bands[1], "wrapped line two").toBeGreaterThan(20);
  });

  test("the thick header border and the strikethrough are drawn, and their neighbours are not", async ({ page }) => {
    await openBudget(page, seed(), "light");
    const GUTTER = 46;
    const HEADER = 24;
    const rowTop = [0, 30, 51, 93, 114, 135, 156, 177, 198].map(y => HEADER + y); // 30, 21, 42, then 21 each
    const colLeft = [0, 90, 170, 250, 330, 420, 640].map(x => GUTTER + x);
    const black = (p: number[]) => p.every(v => v < 70);
    /** Share of a pixel row that satisfies `ok`, best row of the band. */
    const bestRow = (px: number[][], width: number, ok: (p: number[]) => boolean) => {
      let best = 0;
      for (let r = 0; r * width < px.length; r++) best = Math.max(best, px.slice(r * width, (r + 1) * width).filter(ok).length / width);
      return best;
    };
    // Border: B2 "Q1" (row 1, col 1) has a thick black bottom edge on the line y = rowTop[2]. Look 4 px either side.
    const w = 60;
    const edge = (row: number) => pixels(page, colLeft[1]! + 10, rowTop[row]! - 4, w, 8);
    expect(bestRow(await edge(2), w, black), "thick black border under the header cell").toBeGreaterThan(0.95);
    // B3 (row 2) has only a thin grey bottom edge: a grey line, never black. The unformatted cell in row 8 has no edge at all.
    const grey = (p: number[]) => p.every(v => Math.abs(v - 128) <= 24);
    expect(bestRow(await edge(3), w, black), "neighbour with a grey border has no black line").toBeLessThan(0.2);
    expect(bestRow(await edge(3), w, grey), "neighbour's own grey line").toBeGreaterThan(0.95);
    const plain = await pixels(page, colLeft[1]! + 10, rowTop[8]! - 4, w, 8);
    expect(bestRow(plain, w, p => p.every(v => v < 200)), "a cell with no format has no line").toBeLessThan(0.2);

    // Strikethrough: F4 "Old vendor" (row 3, col 5) carries a line through the middle of its text; F5 "Renewed" does not.
    // The cell edges are cropped away: only the inside of the cell, where a full pixel row can only come from the strike.
    const ink = (p: number[]) => p.every(v => v < 200);
    const strikeShare = async (row: number) => {
      const width = 120;
      const px = await pixels(page, colLeft[5]! + 4, rowTop[row]! + 3, width, 15);
      const rows = Array.from({ length: 15 }, (_, r) => px.slice(r * width, (r + 1) * width));
      const cols = Array.from({ length: width }, (_, c) => rows.some(r => ink(r[c]!)));
      const first = cols.indexOf(true);
      const last = cols.lastIndexOf(true);
      expect(first, "text drawn").toBeGreaterThanOrEqual(0);
      return Math.max(...rows.map(r => r.slice(first, last + 1).filter(ink).length)) / (last - first + 1);
    };
    expect(await strikeShare(3), "a pixel row across the whole struck text").toBeGreaterThan(0.95);
    expect(await strikeShare(4), "no such row in the cell without strike").toBeLessThan(0.8);
  });

  test("dark theme: text on a light fill with no colour of its own reads dark", async ({ page }) => {
    await openBudget(page, seed(), "dark");
    await select(page, "H20");
    // The header cell "Owner" (A2) is bold on #e0e0e0 with no text colour: the dark theme's own light text would vanish on it.
    const header = await pixels(page, 46 + 6, 24 + 30 + 3, 50, 15);
    expect(share(header, GREY), "the header fill is the light grey").toBeGreaterThan(0.5);
    const ink = header.filter(p => p.every(v => v < 90)).length;
    expect(ink, "dark text pixels on the light header").toBeGreaterThan(20);
    // The title (white colour on navy) keeps its explicit colour: light pixels on the dark fill.
    const title = await pixels(page, 46 + 190, 24 + 6, 40, 18);
    expect(title.filter(p => p.every(v => v > 200)).length, "explicit white text on navy").toBeGreaterThan(20);
  });

  for (const theme of ["light", "dark"] as const) {
    test(`Format menu, ${theme}`, async ({ page }) => {
      await openBudget(page, seed(), theme);
      mkdirSync(SHOTS, { recursive: true });
      await select(page, "A1");
      await page.getByRole("menuitem", { name: "Format" }).click();
      await page.getByRole("menuitem", { name: "Merge cells" }).hover();
      await expect(page.getByRole("menuitem", { name: "Unmerge" })).toBeEnabled();
      await expect(page.getByRole("menuitem", { name: "Merge all" })).toBeDisabled();
      await page.screenshot({ path: `${SHOTS}/sheets-format-menu-${theme}.png` });
    });
  }

  test("Borders popover and colour palette from the toolbar", async ({ page }) => {
    const server = seed();
    await openBudget(page, server, "light");
    mkdirSync(SHOTS, { recursive: true });
    await select(page, "B3:D6");
    await page.getByRole("button", { name: "Fill colour" }).first().click();
    await expect(page.getByRole("group", { name: "Fill colour" })).toBeVisible();
    await expect(page.getByRole("textbox", { name: "Custom colour" })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/sheets-format-colour-light.png` });
    await page.keyboard.press("Escape");
    await expect(page.getByRole("group", { name: "Fill colour" })).toBeHidden();
    await page.getByRole("button", { name: "Borders" }).click();
    const group = page.getByRole("group", { name: "Borders" });
    await expect(group.getByRole("button", { name: "Outer borders" })).toBeVisible();
    await expect(group.getByRole("combobox", { name: "Border style" })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/sheets-format-borders-light.png` });
    // A preset sends ONE borders op for the whole selection, never one op per cell.
    await group.getByRole("button", { name: "Outer borders" }).click();
    await expect.poll(() => server.sheetOps.filter(o => JSON.stringify(o.body).includes('"borders"')).length).toBe(1);
  });

  test("merging cells that hide values asks first; Cancel sends nothing, OK sends one merge", async ({ page }) => {
    const server = seed();
    await openBudget(page, server, "light");
    mkdirSync(SHOTS, { recursive: true });
    await select(page, "B3:C4");
    await page.getByRole("menuitem", { name: "Format" }).click();
    await page.getByRole("menuitem", { name: "Merge cells" }).hover();
    await page.getByRole("menuitem", { name: "Merge all" }).click();
    const dialog = page.getByRole("dialog", { name: "Merge cells?" });
    await expect(dialog).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/sheets-format-merge-confirm-light.png` });
    const before = server.sheetOps.length;
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    expect(server.sheetOps.length, "Cancel sends no op").toBe(before);
    await page.getByRole("menuitem", { name: "Format" }).click();
    await page.getByRole("menuitem", { name: "Merge cells" }).hover();
    await page.getByRole("menuitem", { name: "Merge all" }).click();
    await page.getByRole("dialog", { name: "Merge cells?" }).getByRole("button", { name: "OK" }).click();
    await expect.poll(() => server.sheetOps.slice(before).filter(o => JSON.stringify(o.body).includes('"merge"')).length).toBe(1);
  });

  test("390 px toolbar is one row, with the rest under More", async ({ page }) => {
    await openBudget(page, seed(), "light", 390, 844);
    mkdirSync(SHOTS, { recursive: true });
    await select(page, "B3");
    const bar = page.getByRole("toolbar", { name: "Formatting" });
    const metrics = await bar.evaluate(el => {
      const tops = [...el.querySelectorAll<HTMLElement>("[data-toolbar-item]")].map(i => Math.round(i.getBoundingClientRect().top));
      return { rows: new Set(tops).size, scroll: el.scrollWidth, client: el.clientWidth };
    });
    expect(metrics.rows, "one row").toBe(1);
    expect(metrics.scroll, "nothing to scroll to").toBe(metrics.client);
    await bar.getByRole("button", { name: "More", exact: true }).click();
    await expect(page.getByRole("button", { name: "Borders" })).toBeVisible();
    await page.waitForTimeout(300);
    await page.screenshot({ path: `${SHOTS}/sheets-format-toolbar-390.png` });
  });
});
