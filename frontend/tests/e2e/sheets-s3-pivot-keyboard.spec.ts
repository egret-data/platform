import { test, expect, type Page, type Locator } from "@playwright/test";
import { loginLocalAdmin } from "./helpers";
import { Api, ADMIN, S3_ENABLED, WS, DATABASE, S3_TABLE, tableSource, goTo, shownAt, type Json } from "./sheetsS3Real";

/**
 * The pivot stands in the cells of a sheet (document format 2). Plan E1 item 3 on the S3 seed's table (`seed-s3.sh`; the admin is exempt from its row filter): build a pivot with
 * the keyboard only (Insert menu, the field menu's "Add to Rows"/"Add to Values", the value menu), change the
 * aggregate and "Show values as", undo/redo, drill through a cell (new tab's row count = the cell's count), then close
 * and reopen: everything kept. Opt-in: EGRET_E2E_SHEETS_S3=1.
 */
test.describe("Sheets S3 keyboard pivot (real stack)", () => {
  test.skip(!S3_ENABLED, "opt-in: EGRET_E2E_SHEETS_S3=1");
  test.setTimeout(240_000);

  let admin: Api;
  let id = "";
  test.beforeAll(async () => {
    admin = await Api.login("admin", ADMIN);
  });
  // One each: the tab a test closed can hold control of the workbook for a moment.
  test.beforeEach(async () => {
    id = await admin.createWorkbook("s3 keyboard", {
      schema: 1, active_tab: "tdata", // as a client from before sends it
      tabs: [{ key: "tdata", name: "Orders", kind: "data", source: tableSource(await admin.databaseId(DATABASE), S3_TABLE), calculated: [] }],
    });
  });
  test.afterEach(async () => {
    await admin.trash(id).catch(() => {});
  });
  test.afterAll(async () => {
    await admin.dispose();
  });

  /** Focus a control and press a key: no pointer. */
  async function press(target: Locator, key = "Enter") {
    // a closing popover hands focus back to its trigger a beat later: focus again until it sticks
    await expect(async () => {
      await target.focus();
      await expect(target).toBeFocused({ timeout: 500 });
    }).toPass({ timeout: 15_000 });
    await target.page().keyboard.press(key);
  }
  /** Move focus with ArrowDown inside the open menu until `item` has it (Radix focuses the menu after it opens). */
  async function arrowTo(page: Page, item: Locator) {
    await expect(item).toBeVisible();
    await expect.poll(() => page.evaluate(() => !!document.activeElement?.closest('[role="menu"]'))).toBe(true);
    for (let i = 0; i < 12; i++) {
      if (await expect(item).toBeFocused({ timeout: 250 }).then(() => true, () => false)) break;
      await page.keyboard.press("ArrowDown");
    }
    await expect(item).toBeFocused();
  }
  /** Open a field's menu and pick "Add to <zone>" with the arrow keys and Enter. */
  async function addTo(page: Page, field: string, zone: "Rows" | "Columns" | "Values" | "Filters") {
    // The list is drawn again when the table's columns arrive, and an open menu goes with it: once more.
    await expect(async () => {
      await press(page.getByRole("button", { name: `Field menu for ${field}` }));
      await expect(page.getByRole("menuitem", { name: `Add to ${zone}` })).toBeVisible({ timeout: 2_000 });
    }).toPass({ timeout: 30_000 });
    await arrowTo(page, page.getByRole("menuitem", { name: `Add to ${zone}` }));
    await page.keyboard.press("Enter");
  }
  /** Insert → Pivot table with the keyboard; resolves with the pivot's editor open. */
  async function insertPivot(page: Page) {
    // The table takes the focus once it has its rows.
    await expect(page.getByText(/^[\d,]+ rows$/).first()).toBeVisible({ timeout: 60_000 });
    await press(page.getByRole("menuitem", { name: "Insert", exact: true }));
    await arrowTo(page, page.getByRole("menuitem", { name: /^Pivot table/ }));
    await page.keyboard.press("Enter");
    await press(page.getByRole("dialog", { name: "Insert a pivot table" }).getByRole("button", { name: "Insert" }));
    await expect(page.getByRole("complementary", { name: "Pivot table" })).toBeVisible({ timeout: 60_000 });
  }
  const zone = (page: Page, name: string) => page.getByRole("group", { name });
  /** The rows of the pivot at A1, as text: a row label and its values. */
  async function rows(page: Page): Promise<string[][]> {
    const out: string[][] = [];
    for (let r = 0; r < 12; r++) {
      const row = await Promise.all([0, 1, 2].map((c) => shownAt(page, r, c)));
      if (row.some((t) => t !== "")) out.push(row);
    }
    return out;
  }
  const total = async (page: Page) => (await rows(page)).at(-1)?.[1] ?? "";
  const pivots = async (): Promise<Json[]> => (await admin.workbook(id)).doc.tabs.flatMap((t: Json) => (t.objects ?? []).filter((o: Json) => o.type === "pivot"));
  async function openOrders(page: Page) {
    await loginLocalAdmin(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await page.getByRole("tab", { name: "Orders", exact: true }).click();
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });
  }

  test("keyboard build, aggregate + show-as, undo/redo, rows behind a value, kept after reopen", async ({ page }) => {
    // every save must be accepted
    const refused: string[] = [];
    page.on("response", async (r) => {
      if (["PUT", "POST"].includes(r.request().method()) && /\/(cells|sheets\/[^/]+)$/.test(new URL(r.url()).pathname) && !r.ok()) {
        refused.push(`${r.status()} ${(await r.text().catch(() => "")).slice(0, 300)}`);
      }
    });
    await openOrders(page);
    await insertPivot(page);
    await expect(page.getByRole("tab", { name: /^Pivot/ })).toHaveAttribute("aria-selected", "true");

    // Rows: region; Values: amount (Sum by default)
    await addTo(page, "region", "Rows");
    await expect(zone(page, "Rows").getByRole("button", { name: "region, press Delete to remove" })).toBeVisible();
    await addTo(page, "amount", "Values");
    const sum = zone(page, "Values").getByRole("button", { name: /^Options for Sum of amount/ });
    await expect(sum).toBeVisible();
    await expect.poll(async () => (await rows(page)).map((r) => r[0]), { timeout: 60_000 }).toEqual(expect.arrayContaining(["east", "north", "Grand totals"]));
    const summed = await total(page);

    // Value menu: Sum → Count distinct (one ArrowUp: the radio group wraps to its last item), applied with Enter
    await press(sum);
    const sumRadio = page.getByRole("radio", { name: "Sum" });
    await sumRadio.focus();
    await expect(sumRadio).toBeFocused();
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("Enter");
    const counted = zone(page, "Values").getByRole("button", { name: /^Options for Count distinct of amount/ });
    await expect(counted).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("radio", { name: "Sum" })).toBeHidden();
    await expect.poll(() => total(page), { timeout: 60_000 }).not.toBe(summed);

    await press(counted);
    await press(page.getByRole("combobox", { name: /^Show Count distinct of amount as/ }));
    const pct = page.getByRole("option", { name: /% of grand total/i });
    await expect(pct).toBeVisible();
    await pct.focus();
    await page.keyboard.press("Enter");
    await page.keyboard.press("Escape");
    await expect.poll(() => total(page), { timeout: 60_000 }).toMatch(/^100(\.0+)?\s?%$/);

    // undo: back to plain distinct counts; redo: percent again
    await press(page.getByRole("button", { name: "Undo" }));
    await expect.poll(() => total(page), { timeout: 60_000 }).toMatch(/^[\d,]+$/);
    await press(page.getByRole("button", { name: "Redo" }));
    await expect.poll(() => total(page), { timeout: 60_000 }).toMatch(/^100(\.0+)?\s?%$/);

    // A plain count, and the rows behind the one of east: select the cell, Enter
    await press(zone(page, "Values").getByRole("button", { name: /Add Count of rows/ }));
    const eastRow = async () => (await rows(page)).findIndex((r) => r[0] === "east");
    await expect.poll(async () => (await rows(page))[await eastRow()]?.[2] ?? "", { timeout: 60_000 }).toMatch(/^[\d,]+$/);
    const at = await eastRow();
    const east = Number((await rows(page))[at]![2]!.replace(/,/g, ""));
    expect(east).toBeGreaterThan(0);
    await expect(page.getByRole("status").filter({ hasText: /^(Saved|Not saved.*)$/ }).first()).toHaveText("Saved", { timeout: 30_000 });
    let first = 0;
    while ((await shownAt(page, first, 0)) !== "east") first++;
    await goTo(page, `C${first + 1}`);
    await expect(page.getByRole("textbox", { name: "Name box" })).not.toBeFocused();
    const drill = page.waitForResponse((r) => r.url().includes("/viz/drill") && r.request().method() === "POST");
    await page.keyboard.press("Enter");
    const drilled = await drill;
    expect(drilled.status(), await drilled.text()).toBe(200);
    const drillName: string = (await drilled.json()).tab.name;
    await expect(page.getByRole("tab", { name: drillName })).toHaveAttribute("aria-selected", "true");
    await expect(eastFilter(page), "the new sheet filters to east").toBeVisible({ timeout: 60_000 });
    const drillTable = async (): Promise<string> => (await admin.workbook(id)).doc.tabs.find((t: Json) => t.name === drillName)?.objects?.[0]?.id ?? "";
    await expect.poll(drillTable, { message: "it is saved", timeout: 30_000 }).not.toBe("");
    const table = await drillTable();
    const cnt = await admin.call("POST", `/api/v1/ws/${WS}/sheets/${id}/tabs/${table}/count`, { session: (await admin.open(id, table)).body.session });
    expect(cnt.body.total, JSON.stringify(cnt.body)).toBe(east);

    // close and reopen: fields, aggregate, show-as and the sheet with the rows are kept
    await expect(page.getByRole("status").filter({ hasText: /^Saved$/ }).first()).toBeVisible({ timeout: 30_000 });
    await page.goto("about:blank");
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await page.getByRole("tab", { name: drillName }).click({ timeout: 60_000 });
    await expect(eastFilter(page), "the reopened sheet keeps its filter").toBeVisible({ timeout: 60_000 });
    await page.getByRole("tab", { name: /^Pivot/ }).click();
    await expect.poll(() => total(page), { timeout: 60_000 }).toMatch(/^100(\.0+)?\s?%$/);
    const [kept] = await pivots();
    expect(kept.viz.params.settings).toMatchObject({ "pivot.rows": ["region"], "pivot.metrics": ["count_distinct:amount", "count:*"], "pivot.showValuesAs": { "count_distinct:amount": "pct_total" } });
    expect(kept.viz.params.spec.filters).toEqual([]);
    expect(refused, "refused saves").toEqual([]);
  });

  test("keyboard: the aggregate radios keep focus while arrowing (Sum → Count)", async ({ page }) => {
    await openOrders(page);
    await insertPivot(page);
    await addTo(page, "region", "Rows");
    await addTo(page, "amount", "Values");
    // An open menu goes when the panel is drawn again with the pivot's answer.
    await expect.poll(async () => (await rows(page)).at(-1)?.[0], { timeout: 60_000 }).toBe("Grand totals");
    await press(zone(page, "Values").getByRole("button", { name: /^Options for Sum of amount/ }));
    const sumRadio = page.getByRole("radio", { name: "Sum" });
    await sumRadio.focus();
    // Sum, Average, Min, Max, Count: a radio group moves and selects with the arrow keys
    for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("radio", { name: "Count", exact: true }), "the menu stays open on Count").toBeChecked();
  });

  test("fast user: a just-inserted pivot answers when its fields come before the first save has landed", async ({ page }) => {
    await openOrders(page);
    await insertPivot(page);
    await addTo(page, "region", "Rows");
    await addTo(page, "amount", "Values");
    await expect.poll(async () => (await rows(page)).at(-1)?.[0], { timeout: 60_000 }).toBe("Grand totals");
  });

  test("a filled sheet shows its row count (the count endpoint)", async ({ page }) => {
    await openOrders(page);
    const cnt = await admin.call("POST", `/api/v1/ws/${WS}/sheets/${id}/tabs/tdata/count`, { session: (await admin.open(id, "tdata")).body.session });
    expect(cnt.body.total, JSON.stringify(cnt.body)).toBeGreaterThan(0);
    await expect(page.getByText(`${Number(cnt.body.total).toLocaleString("en-US")} rows`).first(), "not stuck on 'Counting rows…'").toBeVisible({ timeout: 60_000 });
  });

  const eastFilter = (page: Page) => page.getByText("region is east", { exact: true });
});
