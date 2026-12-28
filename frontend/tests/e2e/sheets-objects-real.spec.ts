import { expect, test, type Page } from "@playwright/test";
import { loginLocalAdmin } from "./helpers";
import { ADMIN, Api, WS, type Json } from "./sheetsS2Real";

/**
 * Tables, pivots, extracts and row comments of a sheet against a REAL server and Trino. Opt-in: EGRET_E2E_SHEETS_OBJECTS_REAL names the
 * parts the server has, for example `pivots,comments,extract,tables`. The server runs with EGRET_SHEETS__DOC_SCHEMA=2 and has a Trino
 * connection EGRET_E2E_SHEETS_DB (default `fe2-trino`) with `memory.default.fe2_orders`:
 *   id bigint 1..60 · region North/South/East by id % 3 = 0/1/2 · product Coffee/Tea by id % 2 = 0/1 · amount double = id * 10
 * With EGRET_E2E_TRINO_PORT the connection is made here, to a Trino on 127.0.0.1 without a password, and removed. The part `schema1` is
 * for a server that keeps documents at schema 1 (EGRET_SHEETS__DOC_SCHEMA=1).
 * Each test makes its own workbook and moves it to the trash.
 */
const PARTS = (process.env.EGRET_E2E_SHEETS_OBJECTS_REAL ?? "").split(",");
const SHOTS = process.env.EGRET_E2E_SHOTS;
const API = `/api/v1/ws/${WS}/sheets`;
const needs = (part: string) => test.skip(!PARTS.includes(part), `opt-in: EGRET_E2E_SHEETS_OBJECTS_REAL=${part}`);
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/real-${name}.png` });
};

test.describe("Sheets objects (real server)", () => {
  let admin: Api;
  let source: Json;
  const made: string[] = [];
  let connection: string | null = null;
  test.beforeAll(async () => {
    if (PARTS[0] === "") return;
    admin = await Api.login("admin", ADMIN);
    const port = process.env.EGRET_E2E_TRINO_PORT;
    if (port !== undefined) {
      const created = await admin.call("POST", `/api/ws/${WS}/databases`, { name: process.env.EGRET_E2E_SHEETS_DB ?? "fe2-trino", engine: "trino", host: "127.0.0.1", port: Number(port), options: { user: "egret" } });
      expect(created.status, JSON.stringify(created.body)).toBe(200);
      connection = created.body.id;
    }
    source = { type: "table", database_id: await admin.databaseId(process.env.EGRET_E2E_SHEETS_DB ?? "fe2-trino"), catalog: "memory", schema: "default", table: "fe2_orders" };
  });
  test.afterAll(async () => {
    for (const id of made) await admin.trash(id).catch(() => {});
    if (connection !== null) await admin.call("DELETE", `/api/ws/${WS}/databases/${connection}`).catch(() => {});
    await admin?.dispose();
  });

  const table = () => ({ type: "table", id: "o1", name: "Orders", anchor: { r: 1, c: 0 }, size: { rows: 8, cols: 4 }, source });
  const pivot = { type: "pivot", id: "p1", name: "Pivot 1", anchor: { r: 1, c: 5 }, viz: { source: { tab: "o1" }, viz_type: "pivot_table", filters: [], params: { version: 2, settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["sum:amount"] }, spec: { metrics: ["sum:amount"], dimensions: ["region"], columns: [], orderby: [], rollup_groups: [["region"], []], temporal_units: {}, filters: [], row_limit: 10000 } } } };

  async function open(page: Page, objects: Json[]) {
    const id = await admin.createWorkbook("objects", { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }] });
    made.push(id);
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.locator('[data-object-id="o1"] [data-name="table-row-count"]')).toHaveText("60 rows", { timeout: 60_000 });
    return id;
  }
  const click = async (page: Page, r: number, c: number, button: "left" | "right" = "left") => {
    const b = (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!;
    await page.mouse.click(b.x + 46 + c * 120 + 60, b.y + 24 + r * 21 + 10, { button });
  };
  const says = (page: Page, text: string | RegExp) => expect(page.locator('[data-name="active-cell-live"]')).toContainText(text, { timeout: 30_000 });
  /** What the server holds in the sheet's cells. */
  const cells = async (id: string) => {
    const r = await admin.call("POST", `${API}/${id}/tabs/s1/open`, {});
    expect(r.status, JSON.stringify(r.body)).toBe(200);
    const at = new Map<string, Json>(r.body.sheet.cells.map((x: Json) => [`${x.r},${x.c}`, x.v.v]));
    return (r0: number, c: number) => at.get(`${r0},${c}`) ?? null;
  };

  test("a table: the keys go in and out, and a header click makes a formula the server calculates", async ({ page }) => {
    needs("tables");
    await open(page, [table()]);
    await click(page, 4, 4);
    await page.keyboard.press("ArrowLeft");
    await expect(page.locator('[data-name="table-cell-live"]')).toContainText("Table Orders, amount, row 2,");
    await page.keyboard.press("ControlOrMeta+ArrowDown");
    await expect(page.locator('[data-name="table-cell-live"]')).toContainText("row 60,");
    await page.keyboard.press("Escape");
    await says(page, "A12");
    await page.keyboard.type("=SUM(");
    await expect(page.locator('[data-name="edit-bar"]')).toBeVisible();
    const b = (await page.locator('[data-object-id="o1"]').boundingBox())!;
    await page.mouse.click(b.x + 3 * 120 + 40, b.y + 31);
    await expect(page.locator('[data-name="cell-editor"] textarea')).toHaveValue("=SUM(Orders[amount]");
    await page.keyboard.type(")");
    await page.keyboard.press("Enter");
    await click(page, 11, 0);
    await says(page, /A12, 18,?300/);
    await shot(page, "table");
  });

  test("an edit that reaches under a table is refused with its reason, and the next one is saved", async ({ page }) => {
    needs("tables");
    const id = await open(page, [table()]);
    const goTo = async (address: string) => {
      const name = page.getByRole("textbox", { name: "Name box" });
      await name.fill(address);
      await name.press("Enter");
      await says(page, address);
    };
    await goTo("B4");
    await page.keyboard.type("x");
    await expect(page.locator('[data-name="pivot-notice"]')).toHaveText('That would overlap the table "Orders" (A2:D11). Move the table or pick another place.');
    // Rows through the table: only the server says no.
    await goTo("F5");
    const b = (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!;
    await page.mouse.click(b.x + 20, b.y + 24 + 4 * 21 + 10, { button: "right" });
    await page.getByRole("menuitem", { name: /^Insert 1 row above/ }).click();
    await expect(page.locator('[data-name="sheet-refusal"]')).toContainText('That would split the table "Orders" (A2:D11).');
    await shot(page, "refused");
    await expect(page.getByText(/changed by someone else/)).toHaveCount(0);
    await goTo("F5");
    await page.keyboard.type("saved");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await cells(id))(4, 5), { timeout: 20_000 }).toBe("saved");
    await expect(page.locator('[data-name="sheet-refusal"]')).toHaveCount(0);
  });

  test("a pivot: its groups and totals are cells of the sheet, read-only, beside its table", async ({ page }) => {
    needs("pivots");
    await open(page, [table(), pivot]);
    // Its editor opens beside the sheet with the first press on it: wide enough, its column stays in view.
    await page.setViewportSize({ width: 1800, height: 900 });
    const seen: string[] = [];
    await expect
      .poll(async () => {
        seen.length = 0;
        for (const row of [2, 3, 4]) {
          await click(page, row, 6);
          await page.waitForTimeout(250);
          seen.push(((await page.locator('[data-name="active-cell-live"]').textContent()) ?? "").replace(/,(?=\d{3})/g, "").replace(/^\w+, /, "").replace(/\.0$/, ""));
        }
        return [...seen].sort();
      }, { timeout: 60_000 })
      .toEqual(["5900", "6100", "6300"]);
    await page.keyboard.type("x");
    await expect(page.locator('[data-name="pivot-notice"]')).toHaveText("Pivot table (read-only)");
    await shot(page, "pivot");
  });

  test("a comment on a row: choose the key, write, and find it again after a reload", async ({ page }) => {
    needs("comments");
    await open(page, [table(), pivot]);
    await click(page, 4, 1);
    await click(page, 4, 1, "right");
    await page.getByRole("menuitem", { name: "Comment on this row" }).click();
    const dialog = page.getByRole("dialog", { name: "Row key of Orders" });
    await dialog.getByRole("checkbox", { name: "id" }).click();
    await dialog.getByRole("button", { name: "Save row key" }).click();
    const box = page.getByRole("textbox", { name: /^Comment on Orders, id \d+/ });
    await box.fill("Check this order");
    await page.getByRole("button", { name: "Comment", exact: true }).click();
    // A thread, not the text still standing in the box.
    const thread = page.locator("[data-thread-id]", { hasText: "Check this order" });
    await expect(thread).toBeVisible();
    await shot(page, "comment");
    await page.reload();
    await expect(page.locator('[data-object-id="o1"] [data-name="table-row-count"]')).toHaveText("60 rows", { timeout: 60_000 });
    await click(page, 4, 1);
    await page.getByRole("button", { name: /^Comments, 1 open/ }).click();
    await expect(thread).toBeVisible();
  });

  test("thirty charts: each draws its own numbers, a drag is kept, and scrolling stays smooth", async ({ page }, info) => {
    needs("charts");
    test.setTimeout(240_000);
    const spec = { metrics: ["sum:amount"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} };
    const chart = (n: number) => ({ type: "chart", id: `c${n}`, name: `Chart ${n}`, anchor: { r: 12 + Math.floor(n / 3) * 16, c: (n % 3) * 4 }, px: { w: 440, h: 300 }, viz: { source: { tab: "o1" }, viz_type: ["bar", "line", "pie"][n % 3], filters: [], params: { version: 2, spec, settings: { "cartesian.yMetrics": ["sum:amount"], "cartesian.xAxis": "region", "pie.metric": "sum:amount", "pie.dimensions": ["region"] } } } });
    let now = 0;
    let most = 0;
    const refused: number[] = [];
    page.on("request", r => { if (r.url().endsWith("/viz/run")) most = Math.max(most, ++now); });
    page.on("requestfinished", r => { if (r.url().endsWith("/viz/run")) now -= 1; });
    page.on("requestfailed", r => { if (r.url().endsWith("/viz/run")) now -= 1; });
    page.on("response", r => { if (r.url().endsWith("/viz/run") && r.status() >= 400) refused.push(r.status()); });
    const id = await open(page, [table(), ...Array.from({ length: 30 }, (_, n) => chart(n))]);
    const drawn = (n: number) => page.locator(`[data-object-id="c${n}"]`).getByRole("img", { name: /chart of/i }).first();
    await expect(drawn(0)).toBeVisible({ timeout: 60_000 });
    await page.waitForTimeout(1500);
    await shot(page, "charts");
    // Down the whole sheet and back, a little each frame.
    const frames = await page.evaluate(async () => {
      const el = document.querySelector<HTMLElement>('[data-name="sheet-tab-grid"] .dvn-scroller')!;
      const long: { ms: number; what: string }[] = [];
      const watch = new PerformanceObserver(list => list.getEntries().forEach(e => long.push({ ms: Math.round(e.duration), what: JSON.stringify((e as unknown as { scripts?: { invoker: string; sourceURL: string; duration: number }[] }).scripts?.map(s => `${s.invoker} ${s.sourceURL.split("/").pop()} ${Math.round(s.duration)}`) ?? "") })));
      try { watch.observe({ type: "long-animation-frame" }); } catch { watch.observe({ type: "longtask" }); }
      const gaps: number[] = [];
      let last = performance.now();
      for (const way of [1, -1]) for (let i = 0; i < 300; i++) {
        el.scrollBy(0, way * 12);
        await new Promise<void>(r => requestAnimationFrame(() => r()));
        const t = performance.now();
        gaps.push(t - last);
        last = t;
      }
      await new Promise(r => setTimeout(r, 200));
      watch.disconnect();
      gaps.sort((a, b) => a - b);
      return { p50: gaps[Math.floor(gaps.length * 0.5)]!, p95: gaps[Math.floor(gaps.length * 0.95)]!, max: gaps.at(-1)!, over100: gaps.filter(g => g > 100).length, long };
    });
    info.annotations.push({ type: "frames", description: JSON.stringify(frames) });
    console.log("FRAMES", JSON.stringify(frames), "most at once", most, "refused", JSON.stringify(refused));
    expect(most).toBeLessThanOrEqual(3);
    expect(refused).toEqual([]);
    expect(frames.over100).toBe(0);
    await page.evaluate(() => document.querySelector<HTMLElement>('[data-name="sheet-tab-grid"] .dvn-scroller')!.scrollTo(0, 0));
    const b = (await page.locator('[data-object-id="c1"]').boundingBox())!;
    await page.mouse.move(b.x + 200, b.y + 120);
    await page.mouse.down();
    await page.mouse.move(b.x + 262, b.y + 141, { steps: 5 });
    await page.mouse.move(b.x + 325, b.y + 162, { steps: 5 });
    await page.mouse.up();
    const place = async () => (await admin.workbook(id)).doc.tabs[0].objects.find((o: Json) => o.id === "c1").anchor;
    await expect.poll(place, { timeout: 20_000 }).toEqual({ r: 14, c: 5 });
    // The server has it a moment before this page has the answer, and with it the way back.
    await expect(page.getByRole("button", { name: "Undo", exact: true })).toBeEnabled();
    await page.keyboard.press("ControlOrMeta+z");
    await expect.poll(place, { timeout: 20_000 }).toEqual({ r: 12, c: 4 });
  });

  test("a chart is made from cells, edited in the side panel and drawn again when a cell in its range changes", async ({ page }) => {
    needs("chart-editor");
    const id = await open(page, [table(), pivot]);
    const at = async (address: string) => {
      const nameBox = page.getByRole("textbox", { name: "Name box" });
      await nameBox.fill(address);
      await nameBox.press("Enter");
    };
    for (const [address, text] of [["A20", "Month"], ["B20", "Total"], ["A21", "Jan"], ["B21", "10"], ["A22", "Feb"], ["B22", "20"]] as const) {
      await at(address);
      await page.keyboard.type(text);
      await page.keyboard.press("Enter");
    }
    await expect.poll(async () => Number((await cells(id))(21, 1)), { timeout: 20_000 }).toBe(20);
    await at("A20:B22");
    await page.getByRole("menuitem", { name: "Insert", exact: true }).click();
    await page.getByRole("menuitem", { name: "Chart", exact: true }).click();
    const pane = page.getByRole("complementary", { name: "Chart" });
    await expect(pane.getByRole("textbox", { name: "Title" })).toHaveValue("Chart 1", { timeout: 20_000 });
    const stored = async () => (await admin.workbook(id)).doc.tabs[0].objects.find((o: Json) => o.type === "chart");
    expect(await stored()).toMatchObject({ anchor: { r: 19, c: 2 }, px: { w: 480, h: 300 }, viz: { source: { range: { tab: "s1", range: { r0: 19, c0: 0, r1: 21, c1: 1 }, headers: true } } } });
    await pane.getByRole("combobox").filter({ hasText: "Pick a dimension…" }).click();
    await page.getByRole("option", { name: "Month" }).click();
    await pane.getByRole("button", { name: "add y-axis" }).click();
    await page.getByText("Sum of Total", { exact: true }).first().click();
    await page.keyboard.press("Escape");
    const sums = async () => (await stored()).viz.params.spec;
    await expect.poll(sums, { timeout: 20_000 }).toMatchObject({ dimensions: ["Month"], metrics: ["sum:Total"] });
    const answers: unknown[][][] = [];
    page.on("response", r => { if (r.url().endsWith("/viz/run") && r.ok()) void r.json().then(b => answers.push(b.rows)).catch(() => {}); });
    await expect(page.locator('[data-object-type="chart"]').getByRole("img", { name: /chart of/i }).first()).toBeVisible({ timeout: 30_000 });
    await shot(page, "chart-editor");
    await at("B22");
    await page.keyboard.type("45");
    await page.keyboard.press("Enter");
    await expect.poll(() => JSON.stringify(answers), { timeout: 20_000 }).toMatch(/"?Feb"?,"?45/);
    expect(answers).toHaveLength(1);
  });

  test("a chart moves and sizes with the rows and columns under it, goes to its own sheet and back, and undo is exact", async ({ page }) => {
    needs("own-sheet");
    test.setTimeout(180_000);
    const spec = { metrics: ["sum:amount"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} };
    const chart = { type: "chart", id: "c1", name: "Revenue", anchor: { r: 12, c: 1 }, px: { w: 480, h: 300 }, viz: { source: { tab: "o1" }, viz_type: "bar", filters: [], params: { version: 2, spec, settings: { "cartesian.yMetrics": ["sum:amount"], "cartesian.xAxis": "region" } } } };
    const id = await open(page, [table(), chart]);
    const stored = async () => {
      const { doc } = await admin.workbook(id);
      const host = doc.tabs.find((t: Json) => t.objects?.some((o: Json) => o.id === "c1"));
      const { anchor, px, fill_sheet, home } = host.objects.find((o: Json) => o.id === "c1");
      return { tab: host.key, anchor, px, own: fill_sheet === true, home: home ?? null };
    };
    const start = { tab: "s1", anchor: { r: 12, c: 1 }, px: { w: 480, h: 300 }, own: false, home: null };
    const drawn = page.locator('[data-object-id="c1"]').getByRole("img", { name: /chart of/i }).first();
    /** The chart as drawn is as large as the server says. */
    const agrees = async () => {
      await expect.poll(async () => {
        const b = await page.locator('[data-object-id="c1"]').boundingBox();
        return b === null ? null : { w: Math.round(b.width), h: Math.round(b.height) };
      }, { timeout: 20_000 }).toEqual((await stored()).px);
    };
    const goTo = async (address: string) => {
      const name = page.getByRole("textbox", { name: "Name box" });
      await name.fill(address);
      await name.press("Enter");
      await says(page, address);
    };
    const header = async (r: number | null, c: number | null, item: RegExp) => {
      const b = (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!;
      await page.mouse.click(b.x + (c === null ? 20 : 46 + c * 120 + 60), b.y + (r === null ? 12 : 24 + r * 21 + 10), { button: "right" });
      await page.getByRole("menuitem", { name: item }).click();
    };
    const undo = async () => {
      await expect(page.getByRole("button", { name: "Undo", exact: true })).toBeEnabled();
      await page.getByRole("button", { name: "Undo", exact: true }).click();
    };
    await expect(drawn).toBeVisible({ timeout: 60_000 });
    await agrees();

    // A column under it, right of the table: 120 px wider. A row above it: one down. Each undone to the pixel.
    await goTo("E13");
    await header(null, 4, /^Insert 1 column left/);
    await expect.poll(stored, { timeout: 20_000 }).toEqual({ ...start, px: { w: 600, h: 300 } });
    await agrees();
    await shot(page, "chart-wider");
    await undo();
    await expect.poll(stored, { timeout: 20_000 }).toEqual(start);
    await agrees();
    await goTo("A12");
    await header(11, null, /^Insert 1 row above/);
    await expect.poll(stored, { timeout: 20_000 }).toEqual({ ...start, anchor: { r: 13, c: 1 } });
    await undo();
    await expect.poll(stored, { timeout: 20_000 }).toEqual(start);

    // Out and back.
    await page.getByRole("button", { name: "Actions for Revenue" }).click();
    await page.getByRole("menuitem", { name: "Move to own sheet" }).click();
    await expect(page.locator('[data-name="chart-sheet"]')).toBeVisible();
    await expect(drawn).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => (await stored()).own, { timeout: 20_000 }).toBe(true);
    expect(await stored()).toMatchObject({ anchor: { r: 0, c: 0 }, px: start.px, home: { tab: "s1", anchor: start.anchor } });
    await shot(page, "own-sheet");

    // Its way back follows a row inserted on the sheet it came from.
    await page.getByRole("tab", { name: "Plan" }).click();
    await expect(page.locator('[data-object-id="o1"] [data-name="table-row-count"]')).toHaveText("60 rows", { timeout: 60_000 });
    await goTo("A12");
    await header(11, null, /^Insert 1 row above/);
    await expect.poll(async () => (await stored()).home?.anchor, { timeout: 20_000 }).toEqual({ r: 13, c: 1 });
    await page.getByRole("tab", { name: "Revenue" }).click();
    await page.getByRole("button", { name: "Actions for Revenue" }).click();
    await page.getByRole("menuitem", { name: "Move back to Plan" }).click();
    await expect.poll(stored, { timeout: 20_000 }).toEqual({ ...start, anchor: { r: 13, c: 1 } });
    await expect(drawn).toBeVisible({ timeout: 30_000 });
    await agrees();
    expect((await admin.workbook(id)).doc.tabs).toHaveLength(1);
    await undo();
    await expect.poll(async () => (await stored()).own, { timeout: 20_000 }).toBe(true);
    await expect(page.getByText(/changed by someone else|not saved/i)).toHaveCount(0);
  });

  test("a chart on a dashboard: its tile outlives the moves, links to the chart, and deleting it names the dashboard", async ({ page }) => {
    needs("own-sheet");
    test.setTimeout(180_000);
    const spec = { metrics: ["sum:amount"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} };
    const chart = { type: "chart", id: "c1", name: "Revenue", anchor: { r: 40, c: 6 }, px: { w: 480, h: 300 }, viz: { source: { tab: "o1" }, viz_type: "bar", filters: [], params: { version: 2, spec, settings: { "cartesian.yMetrics": ["sum:amount"], "cartesian.xAxis": "region" } } } };
    const name = `Own sheet ${Date.now().toString(36)}`;
    const made = await admin.call("POST", `/api/ws/${WS}/dashboards`, { name });
    expect(made.status, JSON.stringify(made.body)).toBeLessThan(300);
    const dashboard = made.body.id;
    try {
      const id = await open(page, [table(), chart]);
      await page.goto(`/explore/${WS}/sheets/${id}?object=c1`);
      const object = page.locator('[data-object-id="c1"] [data-name="chart-object"]');
      await expect(object).toHaveAttribute("data-selected", "true", { timeout: 60_000 });
      await expect(object).toBeInViewport({ ratio: 0.9 });
      await page.getByRole("button", { name: "Actions for Revenue" }).click();
      await page.getByRole("menuitem", { name: "Save to dashboard" }).click();
      const dialog = page.getByRole("dialog", { name: "Save to dashboard" });
      await dialog.getByRole("radio", { name }).click();
      await dialog.getByRole("button", { name: "Add to dashboard" }).click();
      await expect(dialog).toContainText(`Added to ${name}`);
      await dialog.getByRole("button", { name: "Done" }).click();
      await page.getByRole("button", { name: "Actions for Revenue" }).click();
      await page.getByRole("menuitem", { name: "Move to own sheet" }).click();
      await expect(page.locator('[data-name="chart-sheet"]')).toBeVisible();
      await expect.poll(async () => (await admin.workbook(id)).doc.tabs.length, { timeout: 20_000 }).toBe(2);
      await page.goto(`/explore/${WS}/dashboards/${dashboard}`);
      const tile = page.locator('[data-card-type="sheet_chart"]');
      await expect(tile.getByRole("img", { name: /chart of/i }).first()).toBeVisible({ timeout: 60_000 });
      await shot(page, "tile");
      await tile.getByRole("link", { name: "Open in Sheets" }).click();
      await expect(page.locator('[data-name="chart-sheet"]')).toBeVisible({ timeout: 60_000 });
      await page.getByRole("button", { name: "Actions for Revenue" }).click();
      await page.getByRole("menuitem", { name: "Delete" }).click();
      await expect(page.getByRole("alertdialog")).toContainText(`Revenue is on 1 dashboard: ${name}`, { timeout: 20_000 });
      await shot(page, "delete-warning");
    } finally {
      await admin.call("DELETE", `/api/ws/${WS}/dashboards/${dashboard}`).catch(() => {});
    }
  });

  test("extract to cells, undo and redo, then explode", async ({ page }) => {
    needs("extract");
    const id = await open(page, [table()]);
    await click(page, 0, 0);
    await page.getByRole("button", { name: "Actions for Orders" }).click();
    await page.getByRole("menuitem", { name: "Extract to cells…" }).click();
    const extract = page.getByRole("dialog", { name: "Extract Orders to cells" });
    await extract.getByRole("textbox", { name: "First cell" }).fill("H2");
    await expect(extract).toContainText("60 rows and 4 columns");
    // A plain Trino source tells nothing of masks: the person says that the columns may go in.
    await extract.getByRole("checkbox", { name: /cannot tell whether these columns are masked: id, region, product, amount/ }).click();
    await expect(extract.getByRole("button", { name: "Extract", exact: true })).toBeEnabled();
    await shot(page, "extract");
    await extract.getByRole("button", { name: "Extract", exact: true }).click();
    await expect(extract).toBeHidden({ timeout: 30_000 });
    let at = await cells(id);
    expect([at(1, 7), at(1, 10)]).toEqual(["id", "amount"]);
    const column = (c: number, from: number) => Array.from({ length: 60 }, (_, i) => Number(at(from + i, c)));
    expect(column(10, 2).reduce((a, b) => a + b)).toBe(18_300);
    await page.keyboard.press("ControlOrMeta+z");
    await expect.poll(async () => (await cells(id))(1, 7), { timeout: 20_000 }).toBeNull();
    await page.keyboard.press("ControlOrMeta+y");
    await expect.poll(async () => (await cells(id))(1, 7), { timeout: 20_000 }).toBe("id");
    await page.getByRole("button", { name: "Actions for Orders" }).click();
    await page.getByRole("menuitem", { name: "Explode table…" }).click();
    const explode = page.getByRole("dialog", { name: "Explode Orders" });
    await explode.getByRole("checkbox", { name: /cannot tell whether these columns are masked/ }).click();
    await explode.getByRole("button", { name: "Explode table" }).click();
    await expect(explode).toBeHidden({ timeout: 30_000 });
    await expect(page.locator('[data-object-id="o1"]')).toHaveCount(0);
    at = await cells(id);
    expect(column(3, 2).reduce((a, b) => a + b)).toBe(18_300);
    await shot(page, "exploded");
  });

  test("schema 1: a sheet and a data tab work as before, and nothing offers a table", async ({ page }) => {
    needs("schema1");
    const id = await admin.createWorkbook("schema1", { schema: 1, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet" }, { key: "t1", name: "Orders", kind: "data", source }] });
    made.push(id);
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });
    await click(page, 1, 1);
    await page.keyboard.type("=SUM(Orders[amount])");
    await page.keyboard.press("Enter");
    await expect.poll(async () => Number((await cells(id))(1, 1)), { timeout: 30_000 }).toBe(18_300);
    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    for (const name of [/^Extract to cells…/, /^Explode table…/, /^Move or resize table…/]) await expect(page.getByRole("menuitem", { name })).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByRole("menuitem", { name: /^Explode table…/ })).toHaveAccessibleDescription("This sheet has no connected table");
    await page.keyboard.press("Escape");
    // A comment on a row of the data tab.
    await page.getByRole("tab", { name: "Orders" }).click();
    const grid = page.locator('[data-name="sheet-grid"]');
    await expect(grid.locator("canvas").first()).toBeVisible({ timeout: 60_000 });
    const b = (await grid.boundingBox())!;
    // The menu is there once the rows and their comments are read, which comes after the grid is drawn.
    const onRow = page.getByRole("menuitem", { name: "Comment on this row" });
    await expect(async () => {
      await page.mouse.click(b.x + 100, b.y + 90, { button: "right" });
      await expect(onRow).toBeVisible({ timeout: 1000 });
    }).toPass({ timeout: 30_000 });
    await onRow.click();
    const dialog = page.getByRole("dialog", { name: "Row key of Orders" });
    await dialog.getByRole("checkbox", { name: "id" }).click();
    await dialog.getByRole("button", { name: "Save row key" }).click();
    await page.getByRole("textbox", { name: /^Comment on Orders, id \d+/ }).fill("Seen at schema 1");
    await page.getByRole("button", { name: "Comment", exact: true }).click();
    await expect(page.locator("[data-thread-id]", { hasText: "Seen at schema 1" })).toBeVisible();
    await shot(page, "schema1");
    expect((await admin.workbook(id)).doc.schema).toBe(1);
  });
});
