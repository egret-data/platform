import { test, expect, type Page, type Route } from "@playwright/test";
import { settled } from "./settled";
import { FakeSheetsServer, IMPORT_PREVIEW, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * S4 F3/F4 on the workbook screen with `/api` mocked (the in-memory sheets server the component tests use, plus the
 * export and import routes answered here), driven with real pointer, keyboard and file chooser:
 *  1. export: progress shows, the done job's file downloads exactly once, Cancel stops polling;
 *  2. import: preview, a column type change and an edited tab name survive a delimiter change, commit adds the tab;
 *  3. a refused file (.xls, or over import_max_mb) shows the server's sentence and nothing is uploaded;
 *  4. a 409 on the save after an import reloads and keeps the imported tab;
 *  5. a viewer sees Import off with the read-only reason (a click uploads nothing), gets no export items without
 *     sheet:export, and a chart tab's menu offers "Download data" only with it;
 *  6. a viewer dropping a file on the grid uploads nothing, opens no import preview and the page stays on the workbook.
 * Opt-in: EGRET_E2E_SHEETS_S4_IO_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S4_IO_MOCK === "1";
const SHEETS = `/api/v1/ws/${WS}/sheets`;
const WRITER = ["sheet:read", "sheet:write", "sheet:manage", "sheet:export", "workspace:read"];

interface Io {
  /** Every request under /api, as `METHOD path`. */
  log: string[];
  /** Polls of each export job. */
  polls: Record<string, number>;
  /** Polls a job answers "running" before it is done; Infinity keeps it running. */
  pollsUntilDone: number;
  importMaxMb: number;
  /** Import uploads seen (multipart). */
  uploads: number;
  /** Query strings of the preview re-reads. */
  refetches: string[];
}

function job(id: string, format: string, state: string, rows: number) {
  return {
    id, state, format, rows_written: rows, truncated: false, file_name: `Orders.${format}`, bytes: state === "done" ? 32 : null,
    error: null, created_at: "2026-12-24T00:00:00Z", expires_at: "2026-12-24T01:00:00Z",
  };
}

async function mockApi(page: Page, server: FakeSheetsServer, permissions: string[], io: Io) {
  const formats: Record<string, string> = {};
  await page.route((u) => u.pathname.startsWith("/api/"), async (route: Route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const method = req.method();
    io.log.push(`${method} ${path}`);
    const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
      route.fulfill({ status, contentType: "application/json", headers, body: body === undefined ? undefined : JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "ada@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions }]);
    }
    if (path === `/api/ws/${WS}/members`) return json({ detail: "forbidden" }, 403);
    if (path === `${SHEETS}/settings`) return json({ max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, import_max_mb: io.importMaxMb });
    if (path === `${SHEETS}/functions`) return json([]);
    if (path === `${WB_URL}/dashboards`) return json({ items: [] });

    // S4 F3 export jobs: queued, then running with rows written, then done after `pollsUntilDone` reads.
    const start = path.match(/\/tabs\/([^/]+)\/export$/);
    if (method === "POST" && start !== null) {
      const id = `j${Object.keys(formats).length + 1}`;
      formats[id] = (req.postDataJSON() as { format: string }).format;
      io.polls[id] = 0;
      return json(job(id, formats[id]!, "queued", 0), 202);
    }
    const file = path.match(/\/exports\/([^/]+)\/file$/);
    if (method === "GET" && file !== null) {
      return route.fulfill({ status: 200, contentType: "text/csv", headers: { "content-disposition": `attachment; filename="Orders.${formats[file[1]!]}"` }, body: "order_id,status\n1,open\n" });
    }
    const poll = path.match(/\/exports\/([^/]+)$/);
    if (poll !== null && method === "GET") {
      const id = poll[1]!;
      io.polls[id] = (io.polls[id] ?? 0) + 1;
      const done = io.polls[id]! > io.pollsUntilDone;
      return json(job(id, formats[id] ?? "csv", done ? "done" : "running", done ? 2 : 10 * io.polls[id]!));
    }
    if (poll !== null && method === "DELETE") return json(undefined, 204);

    // S4 F4 import: a multipart upload, its re-read per delimiter, then the fake server's commit and delete.
    if (method === "POST" && path === `${WB_URL}/imports`) {
      io.uploads += 1;
      return json(IMPORT_PREVIEW, 201);
    }
    if (method === "GET" && path === `${WB_URL}/imports/${IMPORT_PREVIEW.id}`) {
      io.refetches.push(url.search);
      return json({ ...IMPORT_PREVIEW, delimiter: url.searchParams.get("delimiter") ?? "," });
    }

    let body: unknown;
    try { body = req.postDataJSON() ?? undefined; } catch { body = undefined; }
    const reply = server.handle(method, `${path}${url.search}`, body, new Headers(req.headers()));
    return json(reply.body, reply.status, reply.headers ?? {});
  });
}

function seed(chart = false): FakeSheetsServer {
  const server = new FakeSheetsServer();
  server.total = 2;
  if (chart) {
    server.workbook.doc.tabs!.push({
      key: "c1", name: "Orders chart", kind: "chart",
      viz: {
        source: { tab: "t1" }, viz_type: "bar", filters: [],
        params: { version: 2, spec: { metrics: ["count"], dimensions: ["status"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} }, settings: { "cartesian.yMetrics": ["count"], "cartesian.xAxis": "status" } },
      },
    } as never);
  }
  return server;
}

async function open(page: Page, opts: { permissions?: string[]; chart?: boolean; importMaxMb?: number; pollsUntilDone?: number } = {}) {
  const server = seed(opts.chart);
  const io: Io = { log: [], polls: {}, pollsUntilDone: opts.pollsUntilDone ?? 2, importMaxMb: opts.importMaxMb ?? 100, uploads: 0, refetches: [] };
  await mockApi(page, server, opts.permissions ?? WRITER, io);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible({ timeout: 120_000 });
  await expect(page.getByRole("menuitem", { name: "File" })).toBeVisible();
  return { server, io };
}

async function fileMenu(page: Page, item: string) {
  await page.getByRole("menuitem", { name: "File" }).click();
  return page.getByRole("menuitem", { name: item });
}

async function pickFile(page: Page, file: { name: string; mimeType: string; buffer: Buffer }) {
  const chooser = page.waitForEvent("filechooser");
  await (await fileMenu(page, "Import file…")).click();
  await (await chooser).setFiles(file);
}

const CSV = { name: "khách.csv", mimeType: "text/csv", buffer: Buffer.from("Tên,Số\nAn,1\nBình,2\n") };

test.describe("Sheets S4 import and export, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S4_IO_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(180_000);
  test.use({ actionTimeout: 15_000 });

  /** Runs the page's polling timers far past their interval (the test installed `page.clock`). */
  const pastPolls = async (page: Page) => {
    await page.clock.runFor(30_000);
    await settled(page);
  };

  test("File ▸ Export tab as Excel: progress shows, the file downloads exactly once", async ({ page }) => {
    await page.clock.install();
    const { io } = await open(page, { pollsUntilDone: 2 });
    // An anchor download is fetched by the browser itself, outside page.route: count the download events instead.
    const downloads: string[] = [];
    page.on("download", (d) => downloads.push(`${d.suggestedFilename()} ${new URL(d.url()).pathname}`));
    const first = page.waitForEvent("download");
    await (await fileMenu(page, "Export tab as Excel (.xlsx)")).click();
    const toast = page.getByRole("region", { name: "Downloads" });
    await expect(toast.getByRole("status")).toHaveText(/Exporting Orders\.xlsx… \d+ rows/);
    expect((await first).suggestedFilename()).toBe("Orders.xlsx");
    await expect(toast.getByRole("status")).toHaveText("Downloaded Orders.xlsx");
    // Polling has stopped and the one-time file is never fetched again.
    const polls = io.polls.j1;
    await pastPolls(page);
    expect(io.polls.j1).toBe(polls);
    expect(downloads).toEqual([`Orders.xlsx ${WB_URL}/exports/j1/file`]);
  });

  test("tab menu ▸ Download as CSV: Cancel stops polling and nothing downloads", async ({ page }) => {
    await page.clock.install();
    const { io } = await open(page, { pollsUntilDone: Infinity });
    let downloads = 0;
    page.on("download", () => (downloads += 1));
    await page.getByRole("tab", { name: "Orders" }).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Download as CSV" }).click();
    const toast = page.getByRole("region", { name: "Downloads" });
    await expect(toast.getByRole("status")).toHaveText(/Exporting Orders\.csv… [1-9]\d* rows/);
    await toast.getByRole("button", { name: "Cancel export of Orders.csv" }).click();
    await expect(toast.getByRole("status")).toHaveText("Export cancelled");
    await expect.poll(() => io.log.filter((l) => l === `DELETE ${WB_URL}/exports/j1`).length).toBe(1);
    const polls = io.polls.j1;
    await pastPolls(page);
    expect(io.polls.j1).toBe(polls);
    expect(downloads).toBe(0);
  });

  test("import via the file chooser: a type change and the tab name survive a delimiter change; Import adds the tab", async ({ page }) => {
    const { io, server } = await open(page);
    await pickFile(page, CSV);
    const dialog = page.getByRole("dialog", { name: "Import khách.csv" });
    await expect(dialog.getByRole("region", { name: "Preview" })).toContainText("An");
    expect(io.uploads).toBe(1);

    // the "Số" column: number → text, with the keyboard
    const type = dialog.getByRole("combobox", { name: "Type of column Số" });
    await type.focus();
    await page.keyboard.press("Enter");
    await page.getByRole("option", { name: /^Text/ }).click();
    await expect(type).toHaveText(/Text/);
    const name = dialog.getByLabel("Tab name");
    await name.fill("Khách hàng");

    await dialog.getByRole("combobox", { name: "Delimiter" }).click();
    await page.getByRole("option", { name: "Semicolon ;" }).click();
    await expect(dialog.getByRole("combobox", { name: "Delimiter" })).toHaveText(/Semicolon/);
    expect(io.refetches.at(-1)).toContain("delimiter=%3B");
    await expect(name).toHaveValue("Khách hàng");
    await expect(type).toHaveText(/Text/);

    await dialog.getByRole("button", { name: "Import" }).click();
    await expect(dialog).toHaveCount(0);
    const commit = server.importCommits.at(-1) as { tab_name: string; columns: { index: number; type: string }[] };
    expect(commit.tab_name).toBe("Khách hàng");
    expect(commit.columns.find((c) => c.index === 1)?.type).toBe("text");
    await expect(page.getByRole("tab", { name: "Khách hàng" })).toBeVisible();
    await expect.poll(() => server.workbook.doc.tabs?.some((t) => t.name === "Khách hàng" && t.kind === "sheet")).toBe(true);
  });

  test("a .xls file is refused with the server's sentence and nothing is uploaded", async ({ page }) => {
    const { io } = await open(page);
    await pickFile(page, { name: "old.xls", mimeType: "application/vnd.ms-excel", buffer: Buffer.from("not really") });
    const dialog = page.getByRole("dialog", { name: "Import old.xls" });
    await expect(dialog.getByRole("alert")).toHaveText("Save the file as .xlsx or .csv and try again.");
    await dialog.getByRole("button", { name: "Close" }).click();
    await expect(dialog).toHaveCount(0);
    expect(io.uploads).toBe(0);
    expect(io.log.filter((l) => l.includes("/imports"))).toEqual([]);
  });

  test("a file over import_max_mb is refused with the server's sentence and nothing is uploaded", async ({ page }) => {
    const { io } = await open(page, { importMaxMb: 1 });
    await expect.poll(() => io.log.includes(`GET ${SHEETS}/settings`)).toBe(true);
    await pickFile(page, { name: "big.csv", mimeType: "text/csv", buffer: Buffer.alloc(Math.round(1.5 * 1024 * 1024), 0x61) });
    const dialog = page.getByRole("dialog", { name: "Import big.csv" });
    await expect(dialog.getByRole("alert")).toHaveText("This file is 2 MB; the limit is 1 MB.");
    expect(io.uploads).toBe(0);
    expect(io.log.filter((l) => l.includes("/imports"))).toEqual([]);
  });

  test("a 409 on the save after an import reloads the workbook and keeps the imported tab", async ({ page }) => {
    const { server } = await open(page);
    let conflicts = 0;
    server.putOverride = () => {
      if (conflicts > 0) return null;
      conflicts += 1;
      server.rev += 1; // someone else saved meanwhile
      return { status: 409, body: { error: "The workbook changed", code: "version_conflict", details: { current_version: server.rev } } };
    };
    await pickFile(page, CSV);
    const dialog = page.getByRole("dialog", { name: "Import khách.csv" });
    await expect(dialog.getByRole("region", { name: "Preview" })).toContainText("An");
    await dialog.getByRole("button", { name: "Import" }).click();
    await expect(dialog).toHaveCount(0);
    await expect.poll(() => server.puts.length).toBeGreaterThanOrEqual(2);
    expect(conflicts).toBe(1);
    await expect.poll(() => (server.workbook.doc.tabs ?? []).filter((t) => t.kind === "sheet" && t.content === "c-imported").length).toBe(1);
    await expect(page.getByRole("tab", { name: "khách" })).toBeVisible();
    await expect(page.getByRole("tab", { name: "khách" })).toHaveCount(1);
  });

  test("a viewer without sheet:export: Import is off with the reason, no export items, no chart tab menu", async ({ page }) => {
    const { io } = await open(page, { permissions: ["sheet:read", "workspace:read"], chart: true });
    const importItem = await fileMenu(page, "Import file…");
    await expect(importItem).toBeVisible();
    await expect(importItem).toHaveAttribute("aria-disabled", "true");
    await expect(importItem).toHaveAccessibleDescription("You can view this workbook but not edit it");
    // a pointer click on the off item opens no file chooser and uploads nothing
    // Counted in the page as it happens: the `filechooser` event reaches the test some time later.
    await page.evaluate(() => {
      const w = window as unknown as { choosers: number };
      w.choosers = 0;
      document.addEventListener("click", (e) => (w.choosers += e.target instanceof HTMLInputElement && e.target.type === "file" ? 1 : 0), true);
    });
    await importItem.click({ force: true });
    await settled(page);
    expect(await page.evaluate(() => (window as unknown as { choosers: number }).choosers)).toBe(0);
    expect(io.log.filter((l) => l.includes("/imports"))).toEqual([]);
    if (await page.getByRole("menuitem", { name: "Import file…" }).isVisible()) await page.keyboard.press("Escape");
    await page.getByRole("menuitem", { name: "File" }).click();
    await expect(page.getByRole("menuitem", { name: /^Export / })).toHaveCount(0);
    await page.keyboard.press("Escape");
    await page.getByRole("tab", { name: "Orders chart" }).click({ button: "right" });
    await expect(page.getByRole("menu", { name: "Tab Orders chart" })).toHaveCount(0);
    await expect(page.getByRole("menuitem", { name: /Download/ })).toHaveCount(0);
  });

  test("a viewer drops a file on the grid: nothing is uploaded and no import starts", async ({ page }) => {
    await page.clock.install();
    const { io } = await open(page, { permissions: ["sheet:read", "workspace:read"] });
    const before = page.url();
    const area = page.locator('[data-name="workbook-grid-area"]');
    // A real DataTransfer holding a File, dispatched as the browser would for an OS drag over the grid.
    const dataTransfer = await page.evaluateHandle(() => {
      const dt = new DataTransfer();
      dt.items.add(new File(["Tên,Số\nAn,1\n"], "khách.csv", { type: "text/csv" }));
      return dt;
    });
    await area.dispatchEvent("dragenter", { dataTransfer });
    const over = await area.evaluate((el, dt) => {
      const event = new DragEvent("dragover", { dataTransfer: dt as DataTransfer, bubbles: true, cancelable: true });
      el.dispatchEvent(event);
      return { held: event.defaultPrevented, effect: event.dataTransfer!.dropEffect };
    }, dataTransfer);
    expect(over).toEqual({ held: true, effect: "none" });
    const dropHeld = await area.evaluate((el, dt) => {
      const event = new DragEvent("drop", { dataTransfer: dt as DataTransfer, bubbles: true, cancelable: true });
      el.dispatchEvent(event);
      return event.defaultPrevented;
    }, dataTransfer);
    // held from the browser, which would otherwise open the file and leave the workbook
    expect(dropHeld).toBe(true);
    // An upload that starts late must be caught too: run the page's timers first.
    await page.clock.runFor(5_000);
    await settled(page);
    expect(io.uploads).toBe(0);
    expect(io.log.filter((l) => l.includes("/imports"))).toEqual([]);
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(page.locator('[data-name="tab-notice"]')).toHaveCount(0);
    expect(page.url()).toBe(before);
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
    await expect((await fileMenu(page, "Import file…"))).toHaveAttribute("aria-disabled", "true");
  });

  test("a viewer with sheet:export: the chart tab menu offers Download data only", async ({ page }) => {
    await open(page, { permissions: ["sheet:read", "sheet:export", "workspace:read"], chart: true });
    await page.getByRole("tab", { name: "Orders chart" }).click({ button: "right" });
    const menu = page.getByRole("menu", { name: "Tab Orders chart" });
    await expect(menu.getByRole("menuitem", { name: "Download data as CSV" })).toBeVisible();
    await expect(menu.getByRole("menuitem", { name: "Download data as Excel (.xlsx)" })).toBeVisible();
    await expect(menu.getByRole("menuitem", { name: "Download as CSV" })).toHaveCount(0);
    await expect(menu.getByRole("menuitem", { name: /Rename|Delete|Duplicate/ })).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect((await fileMenu(page, "Import file…"))).toHaveAttribute("aria-disabled", "true");
  });
});
