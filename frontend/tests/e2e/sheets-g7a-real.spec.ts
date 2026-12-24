import { randomBytes } from "node:crypto";
import { test, expect, type Page } from "@playwright/test";
import { loginLocalAdmin } from "./helpers";
import { Api, ADMIN, WS, loginAs, cellAt, type Json } from "./sheetsS2Real";

/**
 * G7a formatting against a REAL server (opt-in: EGRET_E2E_SHEETS_G7A=1, Vite proxying to a server whose
 * database is migrated and has an admin). Sheet tabs only, so no engine or data table is needed.
 * Each test makes its own workbook through the API and moves it to the trash afterwards; the viewer is a
 * user the test creates itself, with a random password, and deletes at the end.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G7A === "1";
const GRID = '[data-name="sheet-tab-grid"] canvas';

// Geometry of the canvas, fixed through `resize` so the pixel checks know where every cell is.
const GUTTER = 46;
const HEADER = 24;
const COL_W = 90;
const ROW_H = 30;
const left = (c: number) => GUTTER + c * COL_W;
const top = (r: number) => HEADER + r * ROW_H;

const YELLOW = "#ffff00";
const hex = (h: string) => [1, 3, 5].map(i => parseInt(h.slice(i, i + 2), 16));
const share = (px: number[][], want: string, tol = 24) => {
  const w = hex(want);
  return px.filter(p => p.every((v, i) => Math.abs(v - w[i]!) <= tol)).length / px.length;
};
const dark = (p: number[]) => p.every(v => v < 90);

/** Every pixel in a rectangle of the grid canvas, in canvas (CSS) pixels. */
async function pixels(page: Page, x: number, y: number, w: number, h: number): Promise<number[][]> {
  return page.evaluate(
    ([x0, y0, w0, h0]) => {
      const canvas = document.querySelector<HTMLCanvasElement>('[data-name="sheet-tab-grid"] canvas')!;
      const k = canvas.width / canvas.getBoundingClientRect().width;
      const d = canvas.getContext("2d")!.getImageData(Math.round(x0! * k), Math.round(y0! * k), Math.round(w0! * k), Math.round(h0! * k)).data;
      const out: number[][] = [];
      for (let i = 0; i < d.length; i += 4) out.push([d[i]!, d[i + 1]!, d[i + 2]!]);
      return out;
    },
    [x, y, w, h],
  );
}
/** Dark pixels of one cell's text area (inside the cell, away from its edges). */
const ink = async (page: Page, r: number, c: number) => (await pixels(page, left(c) + 4, top(r) + 4, COL_W - 8, ROW_H - 8)).filter(dark).length;
/** Width in px of the dark pixels of one cell. */
async function inkWidth(page: Page, r: number, c: number): Promise<number> {
  const w = COL_W - 8;
  const px = await pixels(page, left(c) + 4, top(r) + 4, w, ROW_H - 8);
  const h = ROW_H - 8;
  const cols = Array.from({ length: w }, (_, x) => Array.from({ length: h }, (_, y) => px[y * w + x]!).some(dark));
  const first = cols.indexOf(true);
  return first < 0 ? 0 : cols.lastIndexOf(true) - first + 1;
}

async function select(page: Page, range: string) {
  const box = page.getByRole("textbox", { name: "Name box" });
  await box.click();
  await box.fill(range);
  await page.keyboard.press("Enter");
  await page.waitForTimeout(150);
}
const formatMenu = async (page: Page, sub: string, item: string) => {
  await page.getByRole("menuitem", { name: "Format", exact: true }).click();
  await page.getByRole("menuitem", { name: sub }).hover();
  await page.getByRole("menuitem", { name: item, exact: true }).click();
};
const mergeAll = (page: Page) => formatMenu(page, "Merge cells", "Merge all");
const unmerge = (page: Page) => formatMenu(page, "Merge cells", "Unmerge");

/** Cell-op requests a page has sent and not yet seen answered: the API checks wait for 0, so a check never reads mid-save. */
const inflight = new WeakMap<Page, { n: number }>();
function track(page: Page) {
  const state = { n: 0 };
  inflight.set(page, state);
  const isOp = (url: string, method: string) => method === "POST" && /\/tabs\/[^/]+\/cells(\?|$)/.test(url);
  page.on("request", r => { if (isOp(r.url(), r.method())) state.n++; });
  page.on("requestfinished", r => { if (isOp(r.url(), r.method())) state.n--; });
  page.on("requestfailed", r => { if (isOp(r.url(), r.method())) state.n--; });
}
const settled = (page: Page) => expect.poll(() => inflight.get(page)?.n ?? 0, { timeout: 20_000 }).toBe(0);

async function openWorkbook(page: Page, id: string, width = 1440, height = 900) {
  track(page);
  await page.setViewportSize({ width, height });
  await page.goto(`/explore/${WS}/sheets/${id}`);
  await expect(page.locator(GRID).first()).toBeVisible({ timeout: 30_000 });
  await page.waitForTimeout(600);
}

test.describe.configure({ mode: "serial" });
test.describe("Sheets G7a formatting (real server)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G7A=1");
  test.setTimeout(120_000);

  let admin: Api;
  const made: string[] = [];
  const cleanup: (() => Promise<unknown>)[] = [];

  test.beforeAll(async () => {
    admin = await Api.login("admin", ADMIN);
  });
  test.afterAll(async () => {
    for (const id of made) await admin.trash(id).catch(() => {});
    for (const fn of cleanup) await fn().catch(() => {});
    await admin.dispose();
  });

  /** One workbook with a sheet tab "Budget", fixed column widths and row heights, and `values` typed in. */
  async function make(name: string, values: Record<string, string>) {
    const id = await admin.createWorkbook(name, { schema: 1, active_tab: "t1", tabs: [{ key: "t1", name: "Budget", kind: "sheet" }] });
    made.push(id);
    const o = await admin.open(id, "t1");
    expect(o.status, JSON.stringify(o.body)).toBe(200);
    const cols = Object.fromEntries(Array.from({ length: 14 }, (_, c) => [String(c), COL_W]));
    const rows = Object.fromEntries(Array.from({ length: 12 }, (_, r) => [String(r), ROW_H]));
    const ops: Json[] = [{ op: "resize", cols, rows }];
    for (const [addr, input] of Object.entries(values)) {
      const c = addr.charCodeAt(0) - 65;
      const r = Number(addr.slice(1)) - 1;
      ops.push({ op: "set", r, c, input });
    }
    const r = await admin.ops(id, "t1", o.body.session, ops);
    expect(r.status, JSON.stringify(r.body)).toBe(200);
    return { id, session: o.body.session as string };
  }
  /** The tab as the server reports it now: styles by cell, merges. */
  async function snapshot(id: string, api: Api = admin) {
    const o = await api.open(id, "t1");
    expect(o.status, JSON.stringify(o.body)).toBe(200);
    const sheet = o.body.sheet as Json;
    const style = (r: number, c: number): Json => {
      const cell = cellAt(sheet.cells, r, c);
      return cell === undefined ? {} : (sheet.styles.find((x: Json) => x.id === (cell.s ?? 0)) ?? {});
    };
    return { sheet, style, merges: sheet.merges as Json[], session: o.body.session as string };
  }

  test("bold, fill, a border preset, a number format and a merge survive a reload (snapshot and pixels)", async ({ page }) => {
    const { id } = await make("g7a persist", { A1: "Item", A3: "Item", E1: "1234.5", E2: "1234.5", G1: "m", I1: "m" });
    await loginLocalAdmin(page);
    await openWorkbook(page, id);

    // Bold on A1 (A3 holds the same text and stays plain)
    await select(page, "A1");
    await page.getByRole("button", { name: "Bold", exact: true }).click();
    // Fill B1 yellow
    await select(page, "B1");
    await page.getByRole("button", { name: "Fill colour" }).first().click();
    await page.getByRole("gridcell", { name: YELLOW, exact: true }).click();
    await page.keyboard.press("Escape");
    // Outer border on B3:C4 (one preset, one op)
    await select(page, "B3:C4");
    await page.getByRole("button", { name: "Borders" }).click();
    await page.getByRole("group", { name: "Borders" }).getByRole("button", { name: "Outer borders" }).click();
    await page.keyboard.press("Escape");
    // Currency on E1 (E2 keeps the plain number)
    await select(page, "E1");
    await page.getByRole("button", { name: "Format as currency" }).click();
    // Merge G1:H2 after filling all four cells; I1:J2 is the same fill without a merge (control)
    for (const range of ["G1:H2", "I1:J2"]) {
      await select(page, range);
      await page.getByRole("button", { name: "Fill colour" }).first().click();
      await page.getByRole("gridcell", { name: YELLOW, exact: true }).click();
      await page.keyboard.press("Escape");
    }
    await select(page, "G1:H2");
    await mergeAll(page);

    const check = async (where: string) => {
      const snap = await snapshot(id);
      expect(snap.style(0, 0).b, `${where}: A1 bold`).toBe(true);
      expect(snap.style(2, 0).b ?? false, `${where}: A3 not bold`).toBe(false);
      expect(snap.style(0, 1).fill, `${where}: B1 fill`).toBe(YELLOW);
      for (const [r, c] of [[2, 1], [2, 2], [3, 1], [3, 2]] as const) {
        const b = snap.style(r, c).borders ?? {};
        const sides = [r === 2 && "top", r === 3 && "bottom", c === 1 && "left", c === 2 && "right"].filter(Boolean) as string[];
        for (const side of sides) expect(b[side], `${where}: ${r},${c} ${side} border`).toMatchObject({ style: "thin" });
      }
      expect(snap.style(0, 4).num_fmt, `${where}: E1 number format`).toBeTruthy();
      expect(snap.style(1, 4).num_fmt ?? null, `${where}: E2 plain`).toBeNull();
      expect(snap.merges, `${where}: merges`).toEqual([{ r0: 0, c0: 6, r1: 1, c1: 7 }]);
      // pixels (the selection tints what it covers: park it on an empty cell first)
      await select(page, "J11");
      expect(share(await pixels(page, left(1) + 3, top(0) + 3, COL_W - 6, 4), YELLOW), `${where}: B1 fill pixels`).toBeGreaterThan(0.9);
      expect(await ink(page, 0, 0), `${where}: bold has more ink than plain`).toBeGreaterThan(await ink(page, 2, 0));
      const edge = await pixels(page, left(1) + 8, top(2) - 2, COL_W - 16, 4);
      const rowsWithLine = Array.from({ length: 4 }, (_, y) => edge.slice(y * (COL_W - 16), (y + 1) * (COL_W - 16)).filter(p => p.every(v => v < 70)).length / (COL_W - 16));
      expect(Math.max(...rowsWithLine), `${where}: top border line of B3`).toBeGreaterThan(0.9);
      expect(await inkWidth(page, 0, 4), `${where}: currency text is wider than the plain number`).toBeGreaterThan(await inkWidth(page, 1, 4));
      // the line between G and H inside the merge is gone; between I and J (not merged) it is still drawn
      const strip = async (c: number) => pixels(page, left(c) - 1, top(0) + 3, 2, ROW_H - 6);
      expect(share(await strip(7), YELLOW), `${where}: no grid line inside the merge`).toBeGreaterThan(0.9);
      expect(share(await strip(9), YELLOW), `${where}: grid line between unmerged filled cells`).toBeLessThan(0.9);
    };
    // the edits are sent as the clicks happen: wait until the last ones have landed
    await settled(page);
    await expect.poll(async () => {
      const snap = await snapshot(id);
      return [snap.merges.length, snap.style(1, 9).fill];
    }, { timeout: 15_000 }).toEqual([1, YELLOW]);
    await check("before reload");
    await page.reload();
    track(page);
    await expect(page.locator(GRID).first()).toBeVisible({ timeout: 30_000 });
    await page.waitForTimeout(800);
    await check("after reload");
  });

  test("unmerge", async ({ page }) => {
    const { id, session } = await make("g7a unmerge", { A1: "top-left" });
    const r = await admin.ops(id, "t1", session, [{ op: "merge", range: { r0: 0, c0: 0, r1: 1, c1: 2 }, mode: "all" }]);
    expect(r.status, JSON.stringify(r.body)).toBe(200);
    expect((await snapshot(id)).merges).toHaveLength(1);
    await loginLocalAdmin(page);
    await openWorkbook(page, id);
    await select(page, "A1");
    await unmerge(page);
    await settled(page);
    await expect.poll(async () => (await snapshot(id)).merges, { timeout: 15_000 }).toEqual([]);
    expect((await snapshot(id)).style(0, 0)).toBeDefined();
    await page.reload();
    await expect(page.locator(GRID).first()).toBeVisible({ timeout: 30_000 });
    expect((await snapshot(id)).merges).toEqual([]);
  });

  test("merging over a cell with a value asks first; Cancel changes nothing, OK merges", async ({ page }) => {
    const { id } = await make("g7a merge confirm", { A1: "keep", B1: "hidden" });
    await loginLocalAdmin(page);
    await openWorkbook(page, id);
    await select(page, "A1:B1");
    await mergeAll(page);
    const dialog = page.getByRole("dialog", { name: "Merge cells?" });
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    await page.waitForTimeout(500);
    await settled(page);
    expect((await snapshot(id)).merges, "Cancel merges nothing").toEqual([]);
    await mergeAll(page);
    await page.getByRole("dialog", { name: "Merge cells?" }).getByRole("button", { name: "OK" }).click();
    await settled(page);
    await expect.poll(async () => (await snapshot(id)).merges, { timeout: 15_000 }).toEqual([{ r0: 0, c0: 0, r1: 0, c1: 1 }]);
    const read = await admin.read(id, "t1", (await snapshot(id)).session, { r0: 0, c0: 0, r1: 0, c1: 1 });
    expect(cellAt(read.body.cells, 0, 0)?.v).toMatchObject({ v: "keep" });
  });

  test("a viewer sees the format controls locked, and the server refuses a format op from the viewer", async ({ page }) => {
    const { id } = await make("g7a viewer", { A1: "x", B1: "y" });
    const email = `g7a-viewer-${randomBytes(4).toString("hex")}@egret.local`;
    const password = `Vw-${randomBytes(12).toString("hex")}`;
    const created = await admin.call("POST", "/api/control-plane/users", { email, name: "G7a viewer", password });
    expect(created.status, JSON.stringify(created.body)).toBeLessThan(300);
    const userId = created.body.id as string;
    cleanup.push(() => admin.call("DELETE", `/api/control-plane/users/${userId}`));
    const member = await admin.call("POST", `/api/ws/${WS}/members`, { principal_type: "user", principal_id: userId, role: "ws_viewer" });
    expect(member.status, JSON.stringify(member.body)).toBeLessThan(300);

    // the server refuses every new op kind from a viewer, and nothing changes
    const viewer = await Api.login("viewer", { email, password });
    try {
      const snap = await snapshot(id, viewer);
      const etag = (await viewer.workbook(id)).etag;
      const refused: Record<string, Json> = {
        format: { op: "format", range: { r0: 0, c0: 0, r1: 0, c1: 0 }, style: { b: true } },
        borders: { op: "borders", range: { r0: 0, c0: 0, r1: 0, c1: 0 }, preset: "all", side: { style: "thin", color: "#000000" } },
        merge: { op: "merge", range: { r0: 0, c0: 0, r1: 0, c1: 1 }, mode: "all" },
      };
      for (const [name, op] of Object.entries(refused)) {
        const r = await viewer.ops(id, "t1", snap.session, [op], etag);
        expect(r.status, `${name} from a viewer: ${JSON.stringify(r.body)}`).toBe(403);
      }
      const after = await snapshot(id);
      expect(after.style(0, 0).b ?? false).toBe(false);
      expect(after.merges).toEqual([]);
    } finally {
      await viewer.dispose();
    }

    // and the browser shows the controls locked
    await loginAs(page, { email, password });
    await openWorkbook(page, id);
    await select(page, "A1");
    for (const name of ["Bold", "Fill colour", "Borders", "Format as currency"]) {
      const button = page.getByRole("button", { name, exact: true }).first();
      await expect(button, `${name} is on the toolbar`).toBeVisible();
      await expect(button, `${name} locked`).toHaveAttribute("aria-disabled", "true");
    }
    await page.getByRole("menuitem", { name: "Format", exact: true }).click();
    await expect(page.getByRole("menuitem", { name: "Clear formatting" })).toHaveAttribute("aria-disabled", "true");
    await page.getByRole("menuitem", { name: "Merge cells" }).hover();
    await expect(page.getByRole("menuitem", { name: "Merge all", exact: true }), "Merge all locked").toHaveAttribute("aria-disabled", "true");
  });

  test("two tabs send format ops at the same time: no lost update, no broken grid", async ({ browser }) => {
    const { id } = await make("g7a coedit", { A1: "one", B1: "two", C1: "three", D1: "four" });
    const ctxs = await Promise.all([browser.newContext(), browser.newContext()]);
    try {
      const pages = await Promise.all(ctxs.map(c => c.newPage()));
      for (const p of pages) {
        await loginLocalAdmin(p);
        await openWorkbook(p, id);
      }
      const [a, b] = pages as [Page, Page];
      await Promise.all([select(a, "A1"), select(b, "B1")]);
      // fire both at once: A bolds A1 and fills C1; B italicises B1 and fills D1
      const fill = (hex: string) => async (p: Page) => {
        await p.getByRole("button", { name: "Fill colour" }).first().click();
        await p.getByRole("gridcell", { name: hex, exact: true }).click();
      };
      type Step = [Page, string, (p: Page) => Promise<void>];
      const steps: Step[][] = [
        [
          [a, "A1", p => p.getByRole("button", { name: "Bold", exact: true }).click()],
          [a, "C1", fill(YELLOW)],
        ],
        [
          [b, "B1", p => p.getByRole("button", { name: "Italic", exact: true }).click()],
          [b, "D1", fill("#00ff00")],
        ],
      ];
      const run = async (list: Step[]) => {
        for (const [p, cell, act] of list) {
          await select(p, cell);
          await act(p);
        }
      };
      await Promise.all(steps.map(run));
      await Promise.all(pages.map(settled));
      const done = async () => {
        const s = await snapshot(id);
        return [s.style(0, 0).b === true, s.style(0, 1).i === true, s.style(0, 2).fill === YELLOW, s.style(0, 3).fill === "#00ff00"];
      };
      // The server keeps one winner per version. A tab that lost (409) must say so and stop its queue, never drop the
      // change silently: it shows the banner, Reload brings in the other tab's write, and then the change is redone.
      const have = await done();
      for (const list of steps) {
        const idx = list.map(([, cell]) => ["A1", "B1", "C1", "D1"].indexOf(cell));
        if (idx.every(i => have[i])) continue;
        const page = list[0]![0];
        await expect(page.getByRole("alert"), "a lost save is announced").toContainText("changed by someone else");
        await page.getByRole("alert").getByRole("button", { name: "Reload" }).click();
        await expect(page.locator(GRID).first()).toBeVisible({ timeout: 30_000 });
        await page.waitForTimeout(600);
        await run(list.filter((_, k) => !have[idx[k]!]));
        await settled(page);
      }
      await expect.poll(done, { timeout: 20_000 }).toEqual([true, true, true, true]);

      // API level: eight format ops on the same ETag at once. Each answers 200 or 409; a retry on 409 lands it.
      const o = await admin.open(id, "t1");
      const etag = (await admin.workbook(id)).etag;
      const results = await Promise.all(
        Array.from({ length: 8 }, (_, k) =>
          admin.ops(id, "t1", o.body.session, [{ op: "format", range: { r0: 4 + k, c0: 0, r1: 4 + k, c1: 0 }, style: { b: true } }], etag),
        ),
      );
      expect(results.filter(r => r.status === 200).length, "exactly the winners applied").toBeGreaterThanOrEqual(1);
      // Any 500 fails: the "content of tab t1 is missing" race is fixed on the server (fix/r5-sheets-content-race).
      expect(results.every(r => r.status === 200 || r.status === 409), JSON.stringify(results.map(r => r.status))).toBe(true);
      for (const [k, r] of results.entries()) {
        if (r.status === 200) continue;
        const retry = await admin.ops(id, "t1", o.body.session, [{ op: "format", range: { r0: 4 + k, c0: 0, r1: 4 + k, c1: 0 }, style: { b: true } }]);
        expect(retry.status, JSON.stringify(retry.body)).toBe(200);
      }
      const final = await snapshot(id);
      for (let k = 0; k < 8; k++) expect(final.style(4 + k, 0).b, `row ${4 + k} bold`).toBe(true);
      expect(final.style(0, 0).b).toBe(true);
      expect(final.style(0, 3).fill).toBe("#00ff00");

      // both tabs reload to the same, complete grid
      for (const p of pages) {
        await p.reload();
        track(p);
        await expect(p.locator(GRID).first()).toBeVisible({ timeout: 30_000 });
        await p.waitForTimeout(800);
        expect(share(await pixels(p, left(2) + 3, top(0) + 3, COL_W - 6, 4), YELLOW), "C1 fill after reload").toBeGreaterThan(0.9);
        expect(share(await pixels(p, left(3) + 3, top(0) + 3, COL_W - 6, 4), "#00ff00"), "D1 fill after reload").toBeGreaterThan(0.9);
      }
    } finally {
      await Promise.all(ctxs.map(c => c.close()));
    }
  });
  test("a tab whose version is stale gets a 409, says so, and redoes the change after Reload", async ({ page }) => {
    const { id, session } = await make("g7a forced conflict", { A1: "one", B1: "two" });
    await loginLocalAdmin(page);
    await openWorkbook(page, id);
    await select(page, "A1");
    // Someone else writes first, so this tab's version is stale before it sends anything.
    const other = await admin.ops(id, "t1", session, [{ op: "format", range: { r0: 0, c0: 1, r1: 0, c1: 1 }, style: { i: true } }]);
    expect(other.status, JSON.stringify(other.body)).toBe(200);
    const conflict = page.waitForResponse(r => r.request().method() === "POST" && /\/tabs\/[^/]+\/cells/.test(r.url()));
    await page.getByRole("button", { name: "Bold", exact: true }).click();
    expect((await conflict).status(), "the stale write is refused").toBe(409);
    await settled(page);
    await expect(page.getByRole("alert"), "a lost save is announced").toContainText("changed by someone else");
    expect((await snapshot(id)).style(0, 0).b ?? false, "the refused write did not land").toBe(false);
    await page.getByRole("alert").getByRole("button", { name: "Reload" }).click();
    await expect(page.locator(GRID).first()).toBeVisible({ timeout: 30_000 });
    await page.waitForTimeout(600);
    await select(page, "A1");
    await page.getByRole("button", { name: "Bold", exact: true }).click();
    await settled(page);
    await expect.poll(async () => (await snapshot(id)).style(0, 0).b, { timeout: 20_000 }).toBe(true);
    expect((await snapshot(id)).style(0, 1).i, "the other writer's change is kept").toBe(true);
  });
});

