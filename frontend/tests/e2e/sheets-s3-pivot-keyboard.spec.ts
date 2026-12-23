import { test, expect, type Page, type Locator } from "@playwright/test";
import { loginLocalAdmin } from "./helpers";
import { Api, ADMIN, S3_ENABLED, WS, DATABASE, S3_TABLE, tableSource, nextRun, type Json } from "./sheetsS3Real";

/**
 * Plan E1 item 3 on the S3 seed's table (`seed-s3.sh`; the admin is exempt from its row filter): build a pivot with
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
    const dbId = await admin.databaseId(DATABASE);
    id = await admin.createWorkbook("s3 keyboard", {
      schema: 1, active_tab: "tdata",
      tabs: [{ key: "tdata", name: "Orders", kind: "data", source: tableSource(dbId, S3_TABLE), calculated: [] }],
    });
  });
  test.afterAll(async () => {
    if (id) await admin.trash(id).catch(() => {});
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
    await press(page.getByRole("button", { name: `Field menu for ${field}` }));
    await arrowTo(page, page.getByRole("menuitem", { name: `Add to ${zone}` }));
    await page.keyboard.press("Enter");
  }
  /** Insert → Pivot table with the keyboard; resolves once the new pivot tab is selected. */
  async function insertPivot(page: Page) {
    await press(page.getByRole("menuitem", { name: "Insert" }));
    await arrowTo(page, page.getByRole("menuitem", { name: /^Pivot table/ }));
    await page.keyboard.press("Enter");
  }
  /** The next successful autosave (PUT of the workbook). */
  const nextSave = (page: Page) =>
    page.waitForResponse((r) => r.request().method() === "PUT" && new URL(r.url()).pathname.endsWith(`/sheets/${id}`) && r.ok(), { timeout: 30_000 });
  const zone = (page: Page, name: string) => page.getByRole("group", { name });
  const result = (page: Page) => page.getByTestId("pivot-result");

  test("keyboard build, aggregate + show-as, undo/redo, drill-through count, kept after reopen", async ({ page }) => {
    // every autosave must be accepted (the editor shows a refused save as "Not saved: reconnecting")
    const refusedSaves: string[] = [];
    page.on("response", async (r) => {
      if (r.request().method() === "PUT" && new URL(r.url()).pathname.endsWith(`/sheets/${id}`) && !r.ok()) {
        refusedSaves.push(`${r.status()} ${(await r.text().catch(() => "")).slice(0, 300)}`);
        console.log(`refused autosave: ${refusedSaves.at(-1)}`);
      }
    });
    await loginLocalAdmin(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });

    // Insert → Pivot table, keyboard only. Wait for the new tab's first autosave: a pivot runs only once its tab is
    // saved (see the "fast user" test below for what happens otherwise).
    const firstSave = nextSave(page);
    await insertPivot(page);
    const pivotTab = page.getByRole("tab", { name: /^Pivot/ });
    await expect(pivotTab).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId("pivot-pane")).toBeVisible({ timeout: 60_000 });

    await firstSave;

    // Rows: region; Values: amount (Sum by default)
    await addTo(page, "region", "Rows");
    await expect(zone(page, "Rows").getByRole("button", { name: "region, press Delete to remove" })).toBeVisible();
    const firstRun = nextRun(page, "");
    await addTo(page, "amount", "Values");
    await expect(zone(page, "Values").getByRole("button", { name: /^Options for Sum of amount/ })).toBeVisible();
    await firstRun;
    await expect(result(page).getByRole("row").filter({ hasText: "Grand totals" })).toBeVisible();

    // Value menu: Sum → Count distinct (one ArrowUp: the radio group wraps to its last item), then Show values as →
    // % of grand total (Average/Min/Max offer no percents). One step only: see "aggregate radios keep focus" below.
    const countRun = nextRun(page, "");
    await press(zone(page, "Values").getByRole("button", { name: /^Options for Sum of amount/ }));
    const sumRadio = page.getByRole("radio", { name: "Sum" });
    await sumRadio.focus();
    await expect(sumRadio).toBeFocused();
    // the arrows only pick the aggregate; Enter applies it (one run per applied choice)
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("Enter");
    const counted = await countRun;
    const countLabel = zone(page, "Values").getByRole("button", { name: /^Options for Count distinct of amount/ });
    await expect(countLabel).toBeVisible();
    expect(counted.columns.map((c: Json) => c.name)).toContain("count_distinct:amount");
    // Enter keeps the menu open: close it (Escape hands focus back to its trigger), then reopen it for "Show values as"
    await page.keyboard.press("Escape");
    await expect(page.getByRole("radio", { name: "Sum" })).toBeHidden();

    await press(countLabel);
    await press(page.getByRole("combobox", { name: /^Show Count distinct of amount as/ }));
    const pct = page.getByRole("option", { name: /% of grand total/i });
    await expect(pct).toBeVisible();
    await pct.focus();
    await page.keyboard.press("Enter");
    await page.keyboard.press("Escape");
    await expect(grandCell(page)).toHaveText(/100(\.0+)?\s?%/);

    // undo: back to plain distinct counts; redo: percent again (Undo/Redo buttons, keyboard)
    await press(page.getByRole("button", { name: "Undo" }));
    await expect(grandCell(page)).not.toHaveText(/%/);
    await press(page.getByRole("button", { name: "Redo" }));
    await expect(grandCell(page)).toHaveText(/100(\.0+)?\s?%/);

    // A plain count to drill on: Add Count of rows (button, Enter)
    const rowsRun = nextRun(page, "");
    await press(zone(page, "Values").getByRole("button", { name: /Add Count of rows/ }));
    const withRows = await rowsRun;
    const east = rowCount(withRows, "east");
    expect(east).toBeGreaterThan(0);

    // the drill reads the saved pivot: let autosave land first (and catch a refused save here, not at the drill)
    await expect(page.getByRole("status").filter({ hasText: /^(Saved|Not saved.*)$/ }).first()).toHaveText("Saved", { timeout: 30_000 });
    expect(refusedSaves, "refused autosaves").toEqual([]);

    // drill through the east row's Count of rows cell (double-click; the pivot has no keyboard drill)
    const eastRow = result(page).getByRole("row").filter({ has: page.getByRole("rowheader", { name: "east", exact: true }) });
    const drill = page.waitForResponse((r) => r.url().includes("/viz/drill") && r.request().method() === "POST");
    await eastRow.getByRole("cell").last().dblclick();
    const drilled = await drill;
    expect(drilled.status(), await drilled.text()).toBe(200);
    const drillTab: Json = (await drilled.json()).tab;
    await expect(page.getByRole("tab", { name: drillTab.name })).toHaveAttribute("aria-selected", "true");
    // the drilled tab carries the cell's filter; its rows are counted on the server below (the grid itself waits on a
    // row count the UI never asks for: the status-bar test)
    await expect(eastFilter(page), "the drilled tab filters to east").toBeVisible({ timeout: 60_000 });
    // the editor gives the drilled tab its own key (docOps addDrillTab); find it by name in the saved doc
    let drillKey = "";
    await expect.poll(async () => {
      drillKey = (await admin.workbook(id)).doc.tabs.find((t: Json) => t.name === drillTab.name && t.kind === "data")?.key ?? "";
      return drillKey;
    }, { message: "the drilled tab is autosaved", timeout: 30_000 }).not.toBe("");
    const cnt = await admin.call("POST", `/api/v1/ws/${WS}/sheets/${id}/tabs/${drillKey}/count`, {
      session: (await admin.open(id, drillKey)).body.session,
    });
    expect(Number(cnt.body.count ?? cnt.body.total ?? cnt.body), JSON.stringify(cnt.body)).toBe(east);

    // close and reopen: pivot fields, aggregate, show-as and the drilled tab are kept
    await expect(page.getByRole("status").filter({ hasText: /Saved|All changes saved/i }).first()).toBeVisible({ timeout: 30_000 });
    await page.goto("about:blank");
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.getByRole("tab", { name: drillTab.name })).toBeVisible({ timeout: 60_000 });
    await page.getByRole("tab", { name: drillTab.name }).click();
    await expect(eastFilter(page), "the reopened drilled tab keeps its filter").toBeVisible({ timeout: 60_000 });
    const reopened = nextRun(page, "");
    await page.getByRole("tab", { name: /^Pivot/ }).click();
    await reopened;
    await expect(zone(page, "Rows").getByRole("button", { name: "region, press Delete to remove" })).toBeVisible();
    await expect(zone(page, "Values").getByRole("button", { name: /^Options for Count distinct of amount/ })).toBeVisible();
    await expect(zone(page, "Values").getByRole("button", { name: /^Options for Count of rows/ })).toBeVisible();
    const saved = (await admin.workbook(id)).doc;
    const pv = saved.tabs.find((t: Json) => t.kind === "pivot");
    expect(pv.viz.params.settings["pivot.showValuesAs"]).toEqual({ "count_distinct:amount": "pct_total" });
    expect(pv.viz.params.spec.filters).toEqual([]);
    expect(refusedSaves, "refused autosaves").toEqual([]);
  });

  test("keyboard: the aggregate radios keep focus while arrowing (Sum → Count)", async ({ page }) => {
    await loginLocalAdmin(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/explore/${WS}/sheets/${id}`);
    // the workbook reopens on its last active tab (a pivot an earlier test added): go to the data tab first
    await page.getByRole("tab", { name: "Orders", exact: true }).click();
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });
    const saved = nextSave(page);
    await insertPivot(page);
    await expect(page.getByTestId("pivot-pane")).toBeVisible({ timeout: 60_000 });
    await saved;
    await addTo(page, "region", "Rows");
    await addTo(page, "amount", "Values");
    await press(zone(page, "Values").getByRole("button", { name: /^Options for Sum of amount/ }));
    const sumRadio = page.getByRole("radio", { name: "Sum" });
    await sumRadio.focus();
    // Sum, Average, Min, Max, Count: a radio group moves and selects with the arrow keys
    for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("radio", { name: "Count", exact: true }), "the menu stays open on Count").toBeChecked();
  });

  test("fast user: a just-inserted pivot runs before its first autosave lands", async ({ page }) => {
    await loginLocalAdmin(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/explore/${WS}/sheets/${id}`);
    // the workbook reopens on its last active tab (a pivot an earlier test added): go to the data tab first
    await page.getByRole("tab", { name: "Orders", exact: true }).click();
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });
    await insertPivot(page);
    await expect(page.getByTestId("pivot-pane")).toBeVisible({ timeout: 60_000 });
    // both fields inside the 1.5 s autosave window, as a quick user does
    await addTo(page, "region", "Rows");
    await addTo(page, "amount", "Values");
    await expect(result(page).getByRole("row").filter({ hasText: "Grand totals" }), "the pivot answers (no 'not found: tab')").toBeVisible({ timeout: 60_000 });
  });

  test("status bar: a data tab shows its row count (the count endpoint)", async ({ page }) => {
    await loginLocalAdmin(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await page.getByRole("tab", { name: "Orders", exact: true }).click();
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });
    const tab = (await admin.workbook(id)).doc.tabs.find((t: Json) => t.name === "Orders")?.key;
    const cnt = await admin.call("POST", `/api/v1/ws/${WS}/sheets/${id}/tabs/${tab}/count`, {
      session: (await admin.open(id, tab)).body.session,
    });
    const total = Number(cnt.body.count ?? cnt.body.total);
    expect(total, JSON.stringify(cnt.body)).toBeGreaterThan(0);
    await expect(page.getByText(`${total.toLocaleString("en-US")} rows`), "not stuck on 'Counting rows…'").toBeVisible({ timeout: 60_000 });
  });

  const eastFilter = (page: Page) => page.getByText("region is east", { exact: true });

  const grandCell = (page: Page) => result(page).getByRole("row").filter({ hasText: "Grand totals" }).getByRole("cell").first();

  /** `count:*` of one region at the region level (column dims rolled up / none). */
  function rowCount(run: Json, region: string): number {
    const names: string[] = run.columns.map((c: Json) => c.name);
    const r = names.indexOf("region"), c = names.indexOf("count:*"), g = names.indexOf("__grp_0");
    const row = (run.rows as Json[][]).find((x) => x[r] === region && (g < 0 || Number(x[g]) === 0));
    expect(row, `${region} in ${JSON.stringify(run.rows.slice(0, 5))}`).toBeTruthy();
    return Number(row![c]);
  }
});
