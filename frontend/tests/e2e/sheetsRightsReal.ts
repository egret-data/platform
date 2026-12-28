import { readFileSync } from "node:fs";
import { inflateRawSync } from "node:zlib";
import { expect, type Browser, type BrowserContext, type Locator, type Page, type Request } from "@playwright/test";
import { Api, WS, type Json } from "./sheetsS2Real";

/**
 * Helpers of the `sheets-rights-*-real` specs: the stack of `deploy/sheets-e2e`, its four people and what each of them may see.
 * `just sheets-e2e-test` sets EGRET_E2E_SHEETS_RIGHTS to the fixture file that `just sheets-e2e-start` wrote.
 */
const FILE = process.env.EGRET_E2E_SHEETS_RIGHTS ?? "";
export const RIGHTS_ENABLED = FILE !== "";
export const FX: Json = RIGHTS_ENABLED ? JSON.parse(readFileSync(FILE, "utf8")) : { users: {} };
export const SHEETS = `/api/v1/ws/${WS}/sheets`;
export const PEOPLE = ["all", "masked", "north", "noexport"] as const;
export type Person = (typeof PEOPLE)[number];
export const account = (who: Person) => ({ email: FX.users[who].email as string, password: FX.password as string });
export const signIn = (who: Person) => Api.login(who, account(who));

// ---- the seeded table, by the formulas of start.sh ----------------------------------------------------------------
export const COLUMNS = ["id", "region", "email", "salary", "hours", "status", "hired_on"] as const;
export const ROWS = 60_000;
const REGIONS = ["north", "east", "south", "west"];
export interface Staff { id: number; region: string; email: string; salary: number; hours: number; status: string }
export const staff = (id: number): Staff => ({
  id,
  region: REGIONS[id % 4]!,
  email: `mark-${String(id).padStart(6, "0")}@example.com`,
  salary: (id % 4 === 0 ? 50_000 + ((id * 7919) % 20_000) : 30_000 + ((id * 7919) % 70_000)) + 0.25,
  hours: 20 + (id % 21),
  status: id % 5 === 0 ? "left" : "active",
});
const EVERYONE = Array.from({ length: ROWS }, (_, i) => staff(i + 1));
/** The rows this person's row filter leaves, by id. */
export const rowsOf = (who: Person): Staff[] => (who === "north" ? EVERYONE.filter(s => s.region === "north") : EVERYONE);
/** What `email` and `salary` hold for this person. */
export const emailOf = (who: Person, s: Staff) => (who === "masked" ? "XXXXXXXXXXXXXXXXXXX.com" : s.email);
export const salaryOf = (who: Person, s: Staff): number | null => (who === "masked" ? null : s.salary);
export const sum = (of: number[]) => of.reduce((a, b) => a + b, 0);

/** A text that this person may never be sent: a value under their mask, or of a row their filter hides. */
export function forbiddenIn(who: Person, text: string): string[] {
  const found: string[] = [];
  if (who === "masked") {
    found.push(...(text.match(/mark-\d{6}/g) ?? []));
    // Every salary ends in .25, and no other seeded number does; the sums of a region are named.
    found.push(...(text.match(/(?<![\d.])\d{1,3}(?:,?\d{3})+\.25(?!\d)/g) ?? []));
    for (const region of REGIONS) found.push(...numberIn(text, sum(EVERYONE.filter(s => s.region === region).map(s => s.salary))));
    found.push(...numberIn(text, sum(EVERYONE.map(s => s.salary))));
  } else if (who === "north") {
    found.push(...(text.match(/mark-\d{6}/g) ?? []).filter(m => Number(m.slice(5)) % 4 !== 0));
    text = text.replace(/"avg":"[^"]*"/g, ""); // An average of their own salaries may end like a salary.
    // North earns 50,000.25 to 69,999.25; the others also less and more.
    found.push(...(text.match(/(?<![\d.])\d{1,3}(?:,?\d{3})+\.25(?!\d)/g) ?? []).filter(m => !NORTH_PAY.has(Number(m.replace(/,/g, "")))));
    found.push(...(text.match(/(?<![\w-])(?:east|south|west)(?![\w-])/g) ?? []));
    // The number of all rows is also a usual number of milliseconds: only where it counts rows.
    found.push(...(text.match(/60,000|"(?:total|count|rows)":\s*60000/g) ?? []));
    for (const total of [sum(EVERYONE.map(s => s.hours)), sum(EVERYONE.map(s => s.salary))]) found.push(...numberIn(text, total));
  }
  return [...new Set(found)];
}
const NORTH_PAY = new Set(EVERYONE.filter(s => s.region === "north").map(s => s.salary));
function numberIn(text: string, n: number): string[] {
  const found: string[] = [];
  for (const form of [String(n), n.toLocaleString("en-US")]) if (new RegExp(`(?<![\\d.,])${form.replace(/\./g, "\\.")}(?![\\d,])`).test(text)) found.push(form);
  return found;
}

// ---- workbooks ----------------------------------------------------------------------------------------------------
export const source = () => {
  const [catalog, schema, table] = String(FX.table).split(".");
  return { type: "table", database_id: FX.database_id, catalog, schema, table };
};
export const table = (id: string, name: string, more: Json = {}): Json => ({
  type: "table", id, name, anchor: { r: 0, c: 0 }, size: { rows: 12, cols: COLUMNS.length }, source: source(), sort: [{ column: "id", dir: "asc" }], ...more,
});
export const pivot = (id: string, name: string, anchor: Json, measure: string, of = "staff"): Json => ({
  type: "pivot", id, name, anchor,
  viz: {
    source: { tab: of }, viz_type: "pivot_table", filters: [],
    params: {
      version: 2,
      spec: { metrics: [measure], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 10_000, rollup_groups: [["region"]], temporal_units: {} },
      settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": [measure], "pivot.showRowTotals": true, "pivot.showColTotals": true },
    },
  },
});
export const sheet = (key: string, name: string, objects: Json[] = []): Json => ({ key, name, kind: "sheet", objects });

/** One person's requests to one workbook. */
export class Book {
  constructor(readonly api: Api, readonly id: string) {}
  static async make(api: Api, name: string, tabs: Json[]): Promise<Book> {
    return new Book(api, await api.createWorkbook(`rights ${name}`, { schema: 2, active_tab: tabs[0].key, tabs }));
  }
  as(api: Api) {
    return new Book(api, this.id);
  }
  call(method: "GET" | "POST" | "PUT" | "DELETE", path: string, body?: unknown) {
    return this.api.call(method, `${SHEETS}/${this.id}${path}`, body);
  }
  async ok(method: "GET" | "POST" | "PUT" | "DELETE", path: string, body?: unknown): Promise<Json> {
    const r = await this.call(method, path, body);
    expect(r.status, `${method} ${path}: ${JSON.stringify(r.body).slice(0, 400)}`).toBeLessThan(300);
    return r.body;
  }
  /** A sheet with its pivots calculated, or a table. */
  async open(key: string): Promise<Json> {
    const opened = await this.ok("POST", `/tabs/${key}/open`);
    if (opened.pivots_pending !== true) return opened;
    await this.ok("POST", `/tabs/${key}/pivots/run`, { session: opened.session, pivots: [] });
    return this.ok("POST", `/tabs/${key}/open`);
  }
  async window(key: string, session: string, offset = 0, limit = 50): Promise<Json> {
    const r = await this.api.call202("POST", `${SHEETS}/${this.id}/tabs/${key}/window`, { offset, limit, session });
    expect(r.status, JSON.stringify(r.body).slice(0, 400)).toBe(200);
    return r.body;
  }
  count = async (key: string): Promise<number> => (await this.ok("POST", `/tabs/${key}/count`, { session: (await this.open(key)).session })).total;
  async ops(tab: string, ...ops: Json[]): Promise<Json> {
    const r = await this.api.ops(this.id, tab, null, ops);
    expect(r.status, JSON.stringify(r.body).slice(0, 400)).toBe(200);
    return r.body;
  }
  async rev(): Promise<number> {
    return Number((await this.api.workbook(this.id)).etag.replace(/[^0-9]/g, ""));
  }
  /** The cells of a sheet by address. */
  async cells(tab: string): Promise<Map<string, Json>> {
    return new Map((await this.open(tab)).sheet.cells.map((c: Json) => [address(c.r, c.c), c.v]));
  }
  /** Runs an export to its end and gives the file. */
  async download(key: string, format: "csv" | "xlsx"): Promise<{ job: Json; file: Buffer }> {
    const { session } = await this.open(key);
    let job: Json = {};
    // A person has two downloads at a time, and other tests of the same person run beside this one.
    await expect.poll(async () => {
      const reply = await this.call("POST", `/tabs/${key}/export`, { format, scope: "tab", session });
      job = reply.body;
      return reply.status === 429 ? "busy" : `${reply.status} ${reply.body.code ?? ""}`;
    }, { timeout: 45_000, intervals: [500] }).toBe("202 ");
    await expect.poll(async () => (job = await this.ok("GET", `/exports/${job.id}`)).state, { timeout: 45_000, intervals: [200, 500] }).toBe("done");
    const reply = await this.api.ctx.get(`${SHEETS}/${this.id}/exports/${job.id}/file`);
    expect(reply.status()).toBe(200);
    return { job, file: await reply.body() };
  }
}
export function address(r: number, c: number): string {
  let name = "";
  for (let n = c + 1; n > 0; n = Math.floor((n - 1) / 26)) name = String.fromCharCode(65 + ((n - 1) % 26)) + name;
  return `${name}${r + 1}`;
}

// ---- files --------------------------------------------------------------------------------------------------------
/** RFC 4180, with the byte order mark Excel wants. */
export function readCsv(file: Buffer): string[][] {
  const text = file.toString("utf8").replace(/^\uFEFF/, "");
  const rows: string[][] = [[]];
  let cell = "";
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i]!;
    if (quoted) {
      if (ch !== '"') cell += ch;
      else if (text[i + 1] === '"') cell += text[++i];
      else quoted = false;
    } else if (ch === '"') quoted = true;
    else if (ch === "," || ch === "\n") {
      rows.at(-1)!.push(cell);
      cell = "";
      if (ch === "\n") rows.push([]);
    } else if (ch !== "\r") cell += ch;
  }
  if (cell !== "" || rows.at(-1)!.length > 0) rows.at(-1)!.push(cell);
  else rows.pop();
  return rows;
}

/** Every part of a zip as text: nothing in the file, seen or not, is left out of a search. */
export function unzip(file: Buffer): Map<string, string> {
  const out = new Map<string, string>();
  let at = file.readUInt32LE(file.lastIndexOf(Buffer.from("PK\x05\x06", "latin1")) + 16);
  while (file.readUInt32LE(at) === 0x02014b50) {
    const [method, size, name, extra, note, local] = [file.readUInt16LE(at + 10), file.readUInt32LE(at + 20), file.readUInt16LE(at + 28), file.readUInt16LE(at + 30), file.readUInt16LE(at + 32), file.readUInt32LE(at + 42)];
    const from = local + 30 + file.readUInt16LE(local + 26) + file.readUInt16LE(local + 28);
    const data = file.subarray(from, from + size);
    out.set(file.toString("utf8", at + 46, at + 46 + name), (method === 8 ? inflateRawSync(data) : data).toString("utf8"));
    at += 46 + name + extra + note;
  }
  return out;
}
const plain = (xml: string) => xml.replace(/<[^>]*>/g, "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&amp;/g, "&");
/** The values of one worksheet, the first unless told, by address; numbers as they are stored. */
export function readXlsx(file: Buffer, worksheet = 1): Map<string, string> {
  const parts = unzip(file);
  const shared = [...(parts.get("xl/sharedStrings.xml") ?? "").matchAll(/<si>(.*?)<\/si>/gs)].map(m => plain(m[1]!));
  const out = new Map<string, string>();
  for (const [, attributes, body] of (parts.get(`xl/worksheets/sheet${worksheet}.xml`) ?? "").matchAll(/<c ([^>]*?)(?:\/>|>(.*?)<\/c>)/gs)) {
    const value = body === undefined ? undefined : (/<v>(.*?)<\/v>/s.exec(body)?.[1] ?? /<is>(.*?)<\/is>/s.exec(body)?.[1]);
    if (value === undefined) continue;
    out.set(/r="([A-Z]+\d+)"/.exec(attributes!)![1]!, /t="s"/.test(attributes!) ? shared[Number(value)]! : plain(value));
  }
  return out;
}

// ---- the screen ---------------------------------------------------------------------------------------------------
/** A browser of its own, signed in as this person. */
export async function browserOf(browser: Browser, who: Person): Promise<{ context: BrowserContext; page: Page }> {
  const context = await browser.newContext({ baseURL: FX.base_url, viewport: { width: 1440, height: 900 }, permissions: ["clipboard-read", "clipboard-write"] });
  const reply = await context.request.post("/api/auth/login", { data: account(who) });
  expect(reply.status(), `login ${who}`).toBe(200);
  return { context, page: await context.newPage() };
}
/** Opens the workbook, and says why when the page stays empty. */
export async function goTo(page: Page, book: Book) {
  const wrong: string[] = [];
  page.on("pageerror", error => void wrong.push(`${error.name}: ${error.message}`));
  page.on("requestfailed", request => void (request.resourceType() === "script" && wrong.push(`${request.url()}: ${request.failure()?.errorText}`)));
  await page.goto(`/explore/${WS}/sheets/${book.id}`);
  await page.getByRole("tab").first().waitFor({ timeout: 60_000 }).catch(() => {
    throw new Error(`the workbook did not open: ${wrong.join("; ") || "no error on the page"}`);
  });
}
export const box = (page: Page, id = "staff") => page.locator(`[data-object-id="${id}"]`);
export const says = (page: Page) => page.locator('[data-name="table-cell-live"]');
export const rowCount = (page: Page, id = "staff") => box(page, id).locator('[data-name="table-row-count"]');
export const showTab = (page: Page, name: string) => page.getByRole("tab", { name }).click();
const cellsOf = (grid: Locator): Promise<string[][]> =>
  grid.locator('canvas [role="row"]').evaluateAll(rows => rows.map(row => [...row.querySelectorAll('[role="gridcell"]')].map(cell => cell.textContent ?? "")).filter(cells => cells.length > 0));
/**
 * The rows a grid shows, as its accessible cells read them. Those are written when the grid is drawn, not when rows arrive after it, so
 * with a slow engine they can stay blank under rows that are on the screen: another window size writes them again.
 */
export async function shown(grid: Locator): Promise<string[][]> {
  const rows = await cellsOf(grid);
  if (rows.length === 0 || rows.some(row => row.some(cell => cell !== ""))) return rows;
  const { width, height } = grid.page().viewportSize()!;
  await grid.page().setViewportSize({ width, height: height === 900 ? 921 : 900 });
  return cellsOf(grid);
}
export const sheetGrid = (page: Page) => page.locator('[data-name="sheet-tab-grid"]');
/** The cells of the sheet on screen by address, blank ones left out. A text that is stored as one starts with an apostrophe there. */
export const sheetCells = async (page: Page): Promise<Map<string, string>> =>
  new Map(
    await sheetGrid(page).evaluate(grid => {
      const own = [...grid.querySelectorAll("canvas")].find(c => c.closest("[data-object-id]") === null);
      return [...(own?.querySelectorAll('[role="gridcell"]') ?? [])].map((cell): [string, string] => {
        const letter = (n: number): string => (n < 0 ? "" : letter(Math.floor(n / 26) - 1) + String.fromCharCode(65 + (n % 26)));
        // The first row is the letters.
        return [`${letter(Number(cell.getAttribute("aria-colindex")) - 1)}${Number(cell.closest('[role="row"]')!.getAttribute("aria-rowindex")) - 1}`, cell.textContent ?? ""];
      }).map(([at, text]): [string, string] => [at, text.replace(/^'/, "")]).filter(([, text]) => text !== "");
    }),
  );
export async function select(page: Page, at: string) {
  const name = page.getByRole("textbox", { name: "Name box" });
  await name.fill(at);
  await name.press("Enter");
  await expect(page.locator('[data-name="active-cell-live"]')).toHaveText(new RegExp(`^${at}(?!\\d)`));
}
/**
 * What the sheet says of one cell once it is selected. The grid's own cells give a formula's text, not its value, so a formula is read
 * here. Selecting is not editing: it takes no control of the workbook.
 */
export async function valueAt(page: Page, at: string): Promise<string> {
  await select(page, at);
  return ((await page.locator('[data-name="active-cell-live"]').textContent()) ?? "").replace(/^\w+, ?/, "").replace(/,(?=\d{3})/g, "").replace(/\.0+$/, "");
}
/** The first cell of a table on screen, `right` columns from its left. */
export async function enterTable(page: Page, right = 0, id = "staff") {
  const b = (await box(page, id).boundingBox())!;
  await page.mouse.click(b.x + 20, b.y + 52);
  await expect(says(page)).toContainText("row 1");
  for (let i = 0; i < right; i++) await page.keyboard.press("ArrowRight");
  await expect(says(page)).toContainText(`${COLUMNS[right]}, row 1`);
}
/** The middle of a column's header in a table at A1 whose columns have the sheet's own width. */
export async function header(page: Page, column: (typeof COLUMNS)[number], id = "staff") {
  const b = (await box(page, id).boundingBox())!;
  return { x: b.x + COLUMNS.indexOf(column) * 120 + 60, y: b.y + 31 };
}
export async function columnMenu(page: Page, column: (typeof COLUMNS)[number], item: string) {
  const at = await header(page, column);
  await page.mouse.click(at.x, at.y, { button: "right" });
  await page.getByRole("menu", { name: `Column ${column}` }).getByRole("menuitem", { name: item }).click();
}
export async function filterBy(page: Page, column: (typeof COLUMNS)[number], operator: string, value: string) {
  await columnMenu(page, column, "Filter…");
  await page.getByRole("combobox", { name: "Filter operator" }).click();
  await page.getByRole("option", { name: operator, exact: true }).click();
  await expect(page.getByRole("listbox")).toHaveCount(0);
  await page.getByRole("textbox", { name: "Filter value" }).fill(value);
  // Not Enter: the list gives the focus back to its own button a moment later, and the key would open it again.
  await page.getByRole("button", { name: "Apply filter" }).click();
}
export async function menu(page: Page, top: string, item: string | RegExp): Promise<Locator> {
  await page.getByRole("menuitem", { name: top, exact: true }).click();
  return page.getByRole("menuitem", { name: item });
}

// ---- what a browser is sent ---------------------------------------------------------------------------------------
/**
 * Keeps every API answer a page gets, the live stream chunk by chunk as it comes, and what the page itself holds. Call before the page
 * opens anything. A body that cannot be read is an error of the test: a silent gap would look like a clean page.
 */
export async function record(page: Page) {
  const answers: { url: string; text: string }[] = [];
  const stream: string[] = [];
  const reading = new Map<Request, string>();
  // The page let the request go (a scroll, a change of sheet): it was given nothing.
  page.on("requestfailed", request => void reading.delete(request));
  await page.exposeFunction("__heard", (chunk: string) => void stream.push(chunk));
  await page.addInitScript(() => {
    const own = window.fetch;
    window.fetch = async (...args) => {
      const reply = await own(...args);
      if (reply.headers.get("content-type")?.startsWith("text/event-stream") !== true || reply.body === null) return reply;
      const [mine, theirs] = reply.body.tee();
      void (async () => {
        const reader = mine.getReader();
        const decoder = new TextDecoder();
        for (;;) {
          const { done, value } = await reader.read();
          if (done) return;
          (window as unknown as { __heard: (chunk: string) => void }).__heard(decoder.decode(value, { stream: true }));
        }
      })().catch(() => undefined);
      return new Response(theirs, { status: reply.status, statusText: reply.statusText, headers: reply.headers });
    };
  });
  const unread: string[] = [];
  page.on("response", reply => {
    const url = new URL(reply.url());
    // The list of functions is the same for everyone and has examples about regions.
    if (!url.pathname.startsWith("/api/") || /\/(?:stream|sheets\/functions)$/.test(url.pathname) || [204, 304].includes(reply.status())) return;
    const request = reply.request();
    reading.set(request, url.pathname);
    reply.text().then(
      text => {
        answers.push({ url: `${request.method()} ${url.pathname}${url.search}`, text });
        reading.delete(request);
      },
      () => {
        if (reading.delete(request)) unread.push(url.pathname);
      },
    );
  });
  const held = () =>
    page.evaluate(() => JSON.stringify({ html: document.documentElement.outerHTML.replace(/<(style|script)[^>]*>.*?<\/\1>/gs, ""), fields: [...document.querySelectorAll("input, textarea")].map(e => (e as HTMLInputElement).value), local: { ...localStorage }, session: { ...sessionStorage } }));
  return {
    answers,
    stream,
    /** Every place that holds something this person may not see. */
    async leaks(who: Person): Promise<string[]> {
      await expect.poll(() => [...reading.values()], { message: "answers still being read" }).toEqual([]);
      expect(unread, "answers that could not be read").toEqual([]);
      expect(answers.length, "no answer was recorded").toBeGreaterThan(3);
      return [...answers, { url: "the live stream", text: stream.join("") }, { url: "the page", text: await held() }].flatMap(({ url, text }) => forbiddenIn(who, text).slice(0, 3).map(found => `${url}: ${found}`));
    },
  };
}
