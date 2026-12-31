import { test, expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * The app ships Inter and the Sheets grid draws in it: the font file is fetched from Egret and loaded, digits line up in
 * a column, and a grid painted before the font arrived ends up as one painted after. Nothing here depends on the fonts
 * of the machine: the page's own "Inter" face wins over an installed one, and the checks read the face and the request.
 * Opt-in: EGRET_E2E_SHEETS_FONT_MOCK=1 with Vite (or a built `dist`, for the data-tab tests) on EGRET_E2E_BASE_URL.
 * With EGRET_E2E_SHOTS set, the last test saves the data tab and a sheet tab, light and dark, there.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_FONT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const HARNESS = "/tests/e2e/harness/sheet-tab.html";
const LATIN = /inter-latin-wght-normal[^/]*\.woff2/;
const VIETNAMESE = /inter-vietnamese-wght-normal[^/]*\.woff2/;

/** A right-aligned number column whose digits differ, and Vietnamese text. */
const AMOUNTS = ["1111.10", "8888.80", "1171.41", "123456789012.34"];
const NAMES = ["Hà Nội", "Đà Nẵng", "TP. Hồ Chí Minh", "Phường Quảng Nghĩa"];

// The pages open with `waitUntil: "commit"`: the preloaded font holds the load event back when a test holds the font.
async function openData(page: Page, theme: "light" | "dark" = "light") {
  const server = new FakeSheetsServer();
  server.columns = [
    ...server.columns,
    { id: "amount", title: "amount", type: "n", key: false, masked: false, calc: false, formula: null, error: null },
    { id: "city", title: "city", type: "s", key: false, masked: false, calc: false, formula: null, error: null },
  ];
  const base = server.cellAt.bind(server);
  server.cellAt = (row, col) => (col === 5 ? { t: "n", v: AMOUNTS[row % AMOUNTS.length]! } : col === 6 ? { t: "s", v: NAMES[row % NAMES.length]! } : base(row, col));
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    const url = new URL(req.url());
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (url.pathname === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (url.pathname === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (url.pathname === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"] }]);
    }
    const reply = server.handle(req.method(), `${url.pathname}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  await page.addInitScript(t => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`, { waitUntil: "commit" });
  await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
  await expect(page.locator('[data-name="sheet-status-bar"]')).toContainText("1,000");
}

async function openSheet(page: Page, theme: "light" | "dark" = "light", query = "") {
  await page.route(u => u.pathname.startsWith("/api/"), r => r.fulfill({ status: 404, contentType: "application/json", body: "{}" }));
  await page.goto(`${HARNESS}?theme=${theme}${query}`, { waitUntil: "commit" });
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
}

/** The page's own Inter faces that are loaded, by the start of their unicode range. */
const loadedInter = (page: Page) =>
  page.evaluate(() => [...document.fonts].filter(f => /^"?Inter"?$/.test(f.family) && f.status === "loaded").map(f => f.unicodeRange.split(",")[0]!.trim().toUpperCase()));

/** The bitmap of the grid's canvas. */
const pixels = (page: Page, grid: string) => page.evaluate(g => document.querySelector<HTMLCanvasElement>(`[data-name="${g}"] canvas`)!.toDataURL(), grid);

interface Recorded {
  text: string;
  font: string;
  width: number;
}

/** Before the page's own code: every text painted on a canvas and every text measured, with the font and the width. */
const recordText = (page: Page) =>
  page.addInitScript(() => {
    const w = window as unknown as { painted: Recorded[]; measured: Recorded[] };
    w.painted = [];
    w.measured = [];
    const { fillText, measureText } = CanvasRenderingContext2D.prototype;
    CanvasRenderingContext2D.prototype.fillText = function (text, ...rest) {
      w.painted.push({ text, font: this.font, width: measureText.call(this, text).width });
      return fillText.call(this, text, ...rest);
    };
    CanvasRenderingContext2D.prototype.measureText = function (text) {
      const m = measureText.call(this, text);
      w.measured.push({ text, font: this.font, width: m.width });
      return m;
    };
  });
const recorded = (page: Page) => page.evaluate(() => { const { painted, measured } = window as unknown as { painted: Recorded[]; measured: Recorded[] }; return { painted, measured }; });

test.describe("the app's font in the Sheets grid (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_FONT_MOCK=1");

  test("the font file comes from Egret and is loaded; the Vietnamese one too when a cell needs it", async ({ page }) => {
    const files: { url: string; status: number }[] = [];
    page.on("response", r => {
      if (/\.woff2/.test(r.url())) files.push({ url: r.url(), status: r.status() });
    });
    const outside: string[] = [];
    page.on("request", r => {
      if (/^https?:/.test(r.url()) && new URL(r.url()).origin !== new URL(page.url() === "about:blank" ? r.url() : page.url()).origin) outside.push(r.url());
    });
    await openData(page);
    await expect.poll(() => loadedInter(page)).toEqual(expect.arrayContaining(["U+0-FF", "U+102-103"]));
    await expect.poll(() => page.evaluate(() => [...document.fonts].some(f => /Inter Tabular Digits/.test(f.family) && f.status === "loaded"))).toBe(true);
    expect(files.filter(f => LATIN.test(f.url)).map(f => f.status)).toContain(200);
    expect(files.filter(f => VIETNAMESE.test(f.url)).map(f => f.status)).toContain(200);
    expect(outside).toEqual([]);
  });

  // No `page.route` here: it turns the browser's cache off, which a second face over the same file relies on in Firefox.
  test("two faces read the Latin file, and it is downloaded once", async ({ page }) => {
    await page.goto("/login");
    const width = (text: string) =>
      page.evaluate(t => {
        const ctx = document.createElement("canvas").getContext("2d")!;
        ctx.font = '13px "Inter Tabular Digits", Inter';
        return ctx.measureText(t).width;
      }, text);
    await width("1a");
    const faces = () => page.evaluate(() => [...document.fonts].filter(f => f.status === "loaded" && f.unicodeRange.toUpperCase().match(/^U\+(0-FF|30-39)/)).length);
    await expect.poll(faces).toBe(2);
    expect(await width("1111111111")).toBeCloseTo(await width("8888888888"), 1);
    // Bytes that crossed the network: a copy from the cache transfers none, and one the server only confirms (304) a few hundred.
    const downloads = await page.evaluate(() => (performance.getEntriesByType("resource") as PerformanceResourceTiming[]).filter(e => e.name.includes("inter-latin-wght-normal") && e.transferSize > 10_000).length);
    expect(downloads).toBe(1);
  });

  for (const [name, grid, open] of [["data tab", "sheet-grid", openData], ["sheet tab", "sheet-tab-grid", openSheet]] as const) {
    test(`${name}: digits have one width, text keeps its spacing, and painted is measured`, async ({ page }) => {
      await recordText(page);
      await open(page);
      await expect.poll(async () => (await loadedInter(page)).length).toBeGreaterThan(0);
      await page.waitForTimeout(800);
      const { painted, measured } = await recorded(page);
      // The font a number cell was painted in, and a row number's, as the canvas has them.
      const number = painted.findLast(t => /^[\d.]{4,}$/.test(t.text))!;
      expect(number.font).toMatch(/^13px "?Inter Tabular Digits"?, "?Inter"?,/);
      const widths = await page.evaluate(({ g, font }) => {
        const own = document.querySelector<HTMLCanvasElement>(`[data-name="${g}"] canvas`)!.getContext("2d")!;
        const loose = document.createElement("canvas").getContext("2d")!;
        return [own, loose].flatMap(ctx => ["13px", "26px", "600 13px"].map(size => {
          ctx.save();
          ctx.font = font.replace(/^13px/, size);
          const w = (t: string) => Math.round(ctx.measureText(t).width * 100) / 100;
          const digits = ["1111111111", "8888888888", "0123456789"].map(w);
          const hyphen = w("-");
          ctx.font = `${size} Inter`;
          const plain = w("-");
          ctx.restore();
          return { digits, hyphen, plain };
        }));
      }, { g: grid, font: number.font });
      for (const { digits, hyphen, plain } of widths) {
        expect(digits[1]).toBeCloseTo(digits[0]!, 1);
        expect(digits[2]).toBeCloseTo(digits[0]!, 1);
        expect(hyphen).toBe(plain);
      }
      // The last width of each text in each font: earlier ones may be the fallback font's, before the file arrived.
      const last = new Map(measured.map(t => [`${t.font}|${t.text}`, t.width]));
      const both = [...new Map(painted.map(t => [`${t.font}|${t.text}`, t.width]))].filter(([k]) => last.has(k));
      expect(both.length).toBeGreaterThan(5);
      for (const [key, width] of both) expect(last.get(key), key).toBeCloseTo(width, 1);
    });

    test(`${name}: painted before the font arrived, the grid ends up as one painted after`, async ({ page, context }) => {
      await open(page);
      await expect.poll(() => loadedInter(page)).toEqual(expect.arrayContaining(["U+0-FF", "U+102-103"]));
      await page.waitForTimeout(800);
      const right = await pixels(page, grid);

      const late = await context.newPage();
      let release = () => {};
      const held = new Promise<void>(r => (release = r));
      await late.route(/\.woff2/, async route => {
        await held;
        await route.continue();
      });
      await open(late);
      await late.waitForTimeout(800);
      expect(await loadedInter(late)).toEqual([]);
      expect(await pixels(late, grid)).not.toBe(right);
      release();
      await expect.poll(() => loadedInter(late)).toEqual(expect.arrayContaining(["U+0-FF", "U+102-103"]));
      await expect.poll(async () => (await pixels(late, grid)) === right).toBe(true);
    });
  }

  test("data tab: a fitted column holds its long numbers and times at every zoom", async ({ page }) => {
    await page.setViewportSize({ width: 2400, height: 900 });
    // What the grid paints: a value cut to its column ends in "…".
    await recordText(page);
    await openData(page);
    await expect.poll(async () => (await loadedInter(page)).length).toBeGreaterThan(0);
    await page.waitForTimeout(500);
    for (const zoom of ["50%", "75%", "90%", "100%", "125%", "150%", "200%"]) {
      await page.getByRole("toolbar", { name: "Formatting" }).getByRole("button", { name: "Zoom" }).click();
      await page.evaluate(() => ((window as unknown as { painted: Recorded[] }).painted = []));
      await page.getByRole("menuitemcheckbox", { name: zoom, exact: true }).click();
      await page.waitForTimeout(500);
      // A slow machine may not have repainted yet: wait for the value itself before reading what was painted.
      await expect.poll(async () => (await recorded(page)).painted.map(t => t.text), { message: zoom }).toContain("2026-12-22 07:45:00");
      const cells = (await recorded(page)).painted.map(t => t.text);
      expect(cells.filter(c => c.includes("…")), zoom).toEqual([]);
    }
  });

  test("screenshots: the data tab and a sheet tab, light and dark", async ({ page }) => {
    test.skip(!SHOTS, "set EGRET_E2E_SHOTS");
    await page.setViewportSize({ width: 1440, height: 900 });
    for (const theme of ["light", "dark"] as const) {
      await page.unrouteAll();
      await openData(page, theme);
      await page.waitForTimeout(800);
      await page.screenshot({ path: `${SHOTS}/data-tab-${theme}.png` });
      await page.unrouteAll();
      await openSheet(page, theme, "&full=1");
      await page.waitForTimeout(800);
      await page.screenshot({ path: `${SHOTS}/sheet-tab-${theme}.png` });
    }
    await page.unrouteAll();
    await page.addInitScript(() => localStorage.setItem("egret.sheets.zoom", "200"));
    await openData(page);
    await page.waitForTimeout(800);
    await page.screenshot({ path: `${SHOTS}/data-tab-light-200.png` });
  });
});
