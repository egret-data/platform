import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { TAB, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import { RowCommentsDb, RowCommentsServer } from "@/components/sheets/collab/comments/__tests__/fakeRowComments";
import SheetView from "../SheetView";

/** S5 F6: comments on rows of a connected table, on the workbook screen: a data tab, and a table inside a sheet. */

const h = vi.hoisted(() => ({ perms: new Set<string>(), grids: new Map<string, Record<string, unknown>>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("@glide-grid", async load => {
  const real = await load<typeof import("@glide-grid")>();
  const { createElement, forwardRef } = await import("react");
  return {
    ...real,
    DataEditor: forwardRef((props: Record<string, unknown>, ref) => {
      h.grids.set((props.columns as { id: string }[]).some(c => c.id === "order_id") ? "table" : "sheet", props);
      return createElement(real.DataEditor as never, { ...props, ref } as never);
    }),
  };
});

type Draw = (args: { ctx: unknown; rect: object; row: number; col: number }, content: () => void) => void;
interface Grid {
  drawCell?: Draw;
  onCellContextMenu?: (cell: [number, number], event: object) => void;
  onGridSelectionChange: (s: object) => void;
  onHeaderMenuClick: (col: number, at: object) => void;
  gridSelection?: { current?: { cell: [number, number] } };
  getCellContent: (cell: [number, number]) => { displayData?: string };
}
const grid = () => h.grids.get("table") as unknown as Grid;
/** The rows from 0 to 59 the grid paints a comment marker on, by the order number it shows there. */
function marked(col: number): string[] {
  const out: string[] = [];
  for (let row = 0; row < 60; row++) {
    let fills = 0;
    const ctx = { save() {}, restore() {}, beginPath() {}, moveTo() {}, lineTo() {}, closePath() {}, fill: () => (fills += 1), fillStyle: "" };
    grid().drawCell?.({ ctx, rect: { x: 0, y: 0, width: 100, height: 21 }, row, col }, () => undefined);
    if (fills > 0) out.push(grid().getCellContent([0, row]).displayData!.replace(/\D/g, ""));
  }
  return out;
}
const pick = (row: number) => act(async () => grid().onGridSelectionChange({ columns: selection.columns, rows: selection.rows, current: { cell: [0, row], range: { x: 0, y: row, width: 1, height: 1 }, rangeStack: [] } }));
let selection: { columns: unknown; rows: unknown };
const rightClick = (row: number, col = 0) => act(async () => grid().onCellContextMenu!([col, row], { preventDefault() {}, bounds: { x: 10, y: 10, width: 100, height: 21 } }));

let push: (event: string, data: unknown) => void = () => undefined;
let server: RowCommentsServer;
function open(s: RowCommentsServer, url = `/explore/${WS}/sheets/${WORKBOOK}`) {
  server = s;
  s.installFetch(vi.stubGlobal);
  const inner = globalThis.fetch;
  const state = () => editState({ can: { edit: h.perms.has("sheet:write"), take_over: false, comment: s.canComment } });
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    if (String(input).startsWith(`${WB_URL}/stream`)) {
      const enc = new TextEncoder();
      return new Response(new ReadableStream<Uint8Array>({ start: c => {
        push = (event, data) => c.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));
        push("hello", state());
      } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (String(input) === `${WB_URL}/edit`) return new Response(JSON.stringify(state()), { status: 200, headers: { "content-type": "application/json" } });
    return inner(input, init);
  });
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[url]}>
              <Routes>
                <Route path="/explore/:workspace/sheets/:id" element={<SheetView />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </ThemeProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}
const withTable = (s: RowCommentsServer) => {
  const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
  s.workbook = { ...s.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [{ type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 8, cols: 3 }, source }] }] } };
  return s;
};

beforeEach(async () => {
  const { CompactSelection } = await import("@glide-grid");
  selection = { columns: CompactSelection.empty(), rows: CompactSelection.empty() };
  h.grids.clear();
  h.perms = new Set(["sheet:read", "sheet:write"]);
  Element.prototype.scrollTo = vi.fn() as never;
  Element.prototype.scrollIntoView = vi.fn();
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect);
});
afterEach(() => {
  cleanup();
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const loaded = () => waitFor(() => expect(grid()?.getCellContent([0, 0]).displayData).toBeTruthy());
const menuReady = () => waitFor(() => expect(grid().onCellContextMenu).toBeDefined());
const comment = async (row: number, col = 0) => {
  await menuReady();
  await rightClick(row, col);
  await userEvent.click(await screen.findByRole("menuitem", { name: "Comment on this row" }));
};
const posted = () => server.calls.filter(c => c.route === "POST comments").map(c => c.body as { anchor: object; body: string });
const dialog = () => screen.findByRole("dialog", { name: "Row key of Orders" });

describe("no row key yet", () => {
  it("an editor chooses it first, then the box has the focus and the comment goes to the row", async () => {
    open(new RowCommentsServer());
    await loaded();
    await comment(6);
    const box = await dialog();
    expect(box).toHaveTextContent("must be unique in the whole table, not only in the rows you see");
    expect(within(box).queryByText(/for new comments only/)).toBeNull();
    // order_id is declared unique by the source; a boolean and a timestamp are not offered
    expect(within(box).getAllByRole("checkbox").map(c => c.getAttribute("aria-checked"))).toEqual(["false", "false", "false"]);
    expect(within(box).getByRole("button", { name: "Save row key" })).toBeDisabled();
    await userEvent.click(within(box).getByRole("checkbox", { name: "order_id" }));
    await userEvent.click(within(box).getByRole("button", { name: "Save row key" }));
    const text = await screen.findByRole("textbox", { name: "Comment on Orders, order_id 1006" });
    await waitFor(() => expect(text).toHaveFocus());
    expect(screen.getByText("Everyone who can see this row can read this.")).toBeInTheDocument();
    await userEvent.type(text, "Wrong day");
    await userEvent.keyboard("{Control>}{Enter}{/Control}");
    await waitFor(() => expect(posted()).toEqual([{ rev: 3, anchor: { kind: "table_row", object: TAB, session: "s1", key: ["1006"], column: null }, body: "Wrong day", mentions: [] }]));
    await waitFor(() => expect(marked(-1)).toEqual(["1006"]));
    expect(server.calls.map(c => c.url).join("\n")).not.toContain("1006");
  });

  it("someone who may only comment gets an explanation and no dialog", async () => {
    h.perms = new Set(["sheet:read"]);
    open(new RowCommentsServer());
    await loaded();
    await comment(6);
    expect((await screen.findAllByText("This table has no row key yet. Someone who can edit this workbook has to choose one.")).length).toBeGreaterThan(0);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("button", { name: /row key/i })).toBeNull();
    expect(screen.getByRole("button", { name: "Comment" })).toBeDisabled();
  });
});

describe("a key that is not unique", () => {
  it("opens the dialog again with the text kept, and the text goes to the same row under the new key", async () => {
    const s = new RowCommentsServer();
    s.db.keys[TAB] = ["status"];
    s.refuse = (route, body) => (route === "POST comments" && (body as { anchor: { key: string[] } }).anchor.key.length === 1 ? { status: 409, body: { error: "x", code: "row_key_not_unique" } } : null);
    open(s);
    await loaded();
    await comment(4);
    const text = await screen.findByRole("textbox", { name: "Comment on Orders, status status-1" });
    await userEvent.type(text, "Keep me");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    const box = await dialog();
    expect(within(box).getByRole("alert")).toHaveTextContent("Several rows have the same row key");
    expect(box).toHaveTextContent("A new key is for new comments only.");
    // another row is selected meanwhile: the text belongs to the row it was written for
    await pick(9);
    await userEvent.click(within(box).getByRole("checkbox", { name: "order_id" }));
    await userEvent.click(within(box).getByRole("button", { name: "Save row key" }));
    const again = await screen.findByRole("textbox", { name: "Comment on Orders, status status-1, order_id 1004" });
    expect(again).toHaveValue("Keep me");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    await waitFor(() => expect(posted().at(-1)).toMatchObject({ anchor: { key: ["status-1", "1004"] }, body: "Keep me" }));
    await waitFor(() => expect(again).toHaveValue(""));
  });

  it("a key the server refuses stays in the dialog with a sentence of ours; Cancel keeps the key there was", async () => {
    const s = new RowCommentsServer();
    s.db.keys[TAB] = ["order_id"];
    s.refuse = route => (route.startsWith("PUT") ? { status: 409, body: { error: "server words", code: "row_key_not_unique" } } : null);
    open(s);
    await loaded();
    await comment(1);
    await userEvent.click(await screen.findByRole("button", { name: "Change row key" }));
    const box = await dialog();
    await userEvent.click(within(box).getByRole("checkbox", { name: "order_id" }));
    await userEvent.click(within(box).getByRole("checkbox", { name: "status" }));
    await userEvent.click(within(box).getByRole("button", { name: "Save row key" }));
    expect(await within(box).findByRole("alert")).toHaveTextContent("Several rows have the same values in these columns.");
    expect(box).not.toHaveTextContent("server words");
    await userEvent.click(within(box).getByRole("button", { name: "Cancel" }));
    expect(await screen.findByText("Row key: order_id")).toBeInTheDocument();
  });
});

describe("the marker stays with the row", () => {
  it("through a sort, a refresh and a change somebody else made", async () => {
    const s = new RowCommentsServer();
    s.db.keys[TAB] = ["order_id"];
    s.db.add(TAB, ["order_id"], ["1003"], "third");
    s.db.add(TAB, ["order_id"], ["1008"], "done", undefined, true);
    open(s);
    await loaded();
    await waitFor(() => expect(marked(-1)).toEqual(["1003"]));
    expect(grid().getCellContent([0, 3]).displayData).toMatch(/1.?003/);

    // Somebody comments: the stream says only that comments changed.
    s.db.add(TAB, ["order_id"], ["1050"], "new");
    await act(async () => push("comments", {}));
    await waitFor(() => expect(marked(-1)).toEqual(["1003", "1050"]));

    await userEvent.click(await screen.findByRole("button", { name: /^Comments, 2 open/ }));
    // Rows come in and go out in the source: the same order stands in another row after the table is opened again.
    s.sees = n => n !== 0 && n !== 1;
    s.syncTotal();
    await act(async () => grid().onHeaderMenuClick(0, { x: 0, y: 0, width: 100, height: 40 }));
    await userEvent.click(await screen.findByRole("menuitem", { name: /Sort Z/ }));
    await waitFor(() => expect(grid().getCellContent([0, 0]).displayData).toMatch(/1.?059/), { timeout: 5000 });
    await waitFor(() => expect(marked(-1)).toEqual(["1050", "1003"]));
    expect(grid().getCellContent([0, 56]).displayData).toMatch(/1.?003/);
  });

  it("Show goes to the loaded row; a row that was not read yet is said so", async () => {
    const s = new RowCommentsServer();
    s.orders = 5000;
    s.syncTotal();
    s.db.keys[TAB] = ["order_id"];
    s.db.add(TAB, ["order_id"], ["1030"], "near");
    s.db.add(TAB, ["order_id"], ["5900"], "far");
    open(s);
    await loaded();
    await userEvent.click(await screen.findByRole("button", { name: /^Comments, 2 open/ }));
    await userEvent.click(await screen.findByRole("button", { name: "Show Orders, order_id 1030" }));
    await waitFor(() => expect(grid().gridSelection?.current?.cell[1]).toBe(30));
    await userEvent.click(screen.getByRole("button", { name: "Show Orders, order_id 5900" }));
    expect(await screen.findByText(/This row is not among the rows read so far/)).toBeInTheDocument();
    expect(grid().gridSelection?.current?.cell[1]).toBe(30);
  });
});

describe("two people with different row filters", () => {
  it("see different threads on one table, and neither hears of the other's", async () => {
    const db = new RowCommentsDb();
    db.keys[TAB] = ["order_id"];
    db.add(TAB, ["order_id"], ["1004"], "even only");
    db.add(TAB, ["order_id"], ["1007"], "odd only");
    db.add(TAB, ["order_id"], ["1000"], "both");
    const look = async (sees: (n: number) => boolean) => {
      const s = new RowCommentsServer(db);
      s.sees = sees;
      s.syncTotal();
      const view = open(s);
      await loaded();
      await userEvent.click(await screen.findByRole("button", { name: /^Comments, 2 open/ }));
      await screen.findByText("both");
      const seen = { marks: marked(-1), text: document.body.textContent! };
      view.unmount();
      h.grids.clear();
      return seen;
    };
    const even = await look(n => n % 2 === 0);
    const odd = await look(n => n % 2 === 1 || n === 0);
    expect(even.marks).toEqual(["1000", "1004"]);
    expect(odd.marks).toEqual(["1000", "1007"]);
    expect(even.text).toContain("even only");
    expect(even.text).not.toMatch(/odd only|1007|hidden/i);
    expect(odd.text).toContain("odd only");
    expect(odd.text).not.toMatch(/even only|1004|hidden/i);
  });
});

describe("the rows cannot be looked up", () => {
  it("says only that the comments cannot be shown now, whether or not there are any, and comes back", async () => {
    const texts: string[] = [];
    for (const with_ of [true, false]) {
      const s = new RowCommentsServer();
      s.db.keys[TAB] = ["order_id"];
      if (with_) s.db.add(TAB, ["order_id"], ["1003"], "third");
      s.unavailable = true;
      const view = open(s);
      await loaded();
      await userEvent.click(await screen.findByRole("button", { name: /^Comments, 0 open/ }));
      expect(await screen.findByText("The comments of this table cannot be shown right now.")).toBeInTheDocument();
      const pane = document.querySelector("[data-name='side-panel']")!;
      expect(pane).not.toHaveTextContent(/No open comments|hidden|some/i);
      expect(marked(-1)).toEqual([]);
      texts.push(pane.textContent!);
      if (with_) {
        s.unavailable = false;
        await userEvent.click(screen.getByRole("button", { name: "Try again" }));
        expect(await screen.findByText("third")).toBeInTheDocument();
        expect(screen.queryByText(/cannot be shown right now/)).toBeNull();
      }
      view.unmount();
      h.grids.clear();
    }
    expect(texts[0]).toBe(texts[1]);
  });

  it("threads read before go with the access", async () => {
    const s = new RowCommentsServer();
    s.db.keys[TAB] = ["order_id"];
    s.db.add(TAB, ["order_id"], ["1003"], "third");
    open(s);
    await loaded();
    await userEvent.click(await screen.findByRole("button", { name: /^Comments, 1 open/ }));
    await screen.findByText("third");
    s.refuse = route => (route === "GET comments/rows" ? { status: 403, body: { error: "no", code: "source_forbidden" } } : null);
    await act(async () => push("comments", {}));
    await waitFor(() => expect(screen.queryByText("third")).toBeNull());
    expect(marked(-1)).toEqual([]);
  });
});

describe("a mention of somebody who does not see the row", () => {
  it("is saved, and the author is told nothing about that person", async () => {
    const s = new RowCommentsServer();
    s.db.keys[TAB] = ["order_id"];
    open(s);
    await loaded();
    await comment(2);
    const text = await screen.findByRole("textbox", { name: "Comment on Orders, order_id 1002" });
    await userEvent.type(text, "@lan");
    await userEvent.click(await screen.findByRole("option", { name: "Lan Trần" }, { timeout: 3000 }));
    await userEvent.type(text, "look");
    const before = document.body.textContent!;
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    await waitFor(() => expect(text).toHaveValue(""));
    expect(posted()[0]).toMatchObject({ mentions: ["aaaaaaaa-0000-4000-8000-000000000001"] });
    expect(screen.queryByRole("alert")).toBeNull();
    expect(before + document.body.textContent!).not.toMatch(/cannot see|does not see|no access/i);
  });
});

describe("a table inside a sheet", () => {
  const ready = () => waitFor(() => expect(document.querySelector("[data-name='table-row-count']")?.textContent).toMatch(/\d+ rows/));
  it("its rows are commented from the menu and with Ctrl+Alt+M, in its first column, with its own session", async () => {
    const s = withTable(new RowCommentsServer());
    s.db.keys.o1 = ["order_id"];
    s.db.add("o1", ["order_id"], ["1001"], "first");
    open(s);
    await ready();
    await waitFor(() => expect(marked(0)).toEqual(["1001"]));
    expect(marked(1)).toEqual([]);
    fireEvent.pointerDown(document.querySelector("[data-object-id='o1']")!);
    await comment(2);
    const first = await screen.findByRole("textbox", { name: "Comment on Orders, order_id 1002" });
    await waitFor(() => expect(first).toHaveFocus());
    // the comments on cells are one press away
    await userEvent.click(screen.getByRole("button", { name: "Cells" }));
    expect(screen.getByRole("textbox", { name: /^Comment on Plan!/ })).toBeInTheDocument();
    await pick(3);
    fireEvent.keyDown(document.querySelector("[data-name='table-object']")!, { key: "m", code: "KeyM", ctrlKey: true, altKey: true });
    const text = await screen.findByRole("textbox", { name: "Comment on Orders, order_id 1003" });
    await waitFor(() => expect(text).toHaveFocus());
    await userEvent.type(text, "x");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    await waitFor(() => expect(posted()).toHaveLength(1));
    expect(posted()[0]!.anchor).toMatchObject({ object: "o1", session: "s2" });
  });

  it("a ?comment= link opens the pane on its table, shows the row and focuses the thread", async () => {
    const s = withTable(new RowCommentsServer());
    s.db.keys.o1 = ["order_id"];
    s.db.add("o1", ["order_id"], ["1001"], "other");
    const t = s.db.add("o1", ["order_id"], ["1004"], "linked");
    open(s, `/explore/${WS}/sheets/${WORKBOOK}?comment=${t.id}`);
    await ready();
    expect(await screen.findByText("linked")).toBeInTheDocument();
    await waitFor(() => expect(grid().gridSelection?.current?.cell).toEqual([0, 4]));
    await waitFor(() => expect(document.querySelector(`[data-thread-id='${t.id}']`)).toBeInTheDocument());
  });

  it("a ?comment= link whose threads come before the first rows shows the row once those are read", async () => {
    const s = withTable(new RowCommentsServer());
    s.db.keys.o1 = ["order_id"];
    const t = s.db.add("o1", ["order_id"], ["1004"], "linked");
    const held: (() => void)[] = [];
    s.delay = (_m, path) => (path.endsWith("/tabs/o1/window") ? new Promise<void>(resolve => { held.push(resolve); }) : null);
    open(s, `/explore/${WS}/sheets/${WORKBOOK}?comment=${t.id}`);
    await waitFor(() => expect(held.length).toBeGreaterThan(0));
    await waitFor(() => expect(s.requests.some(r => r.path.includes("comments"))).toBe(true));
    await act(async () => void (await new Promise(r => setTimeout(r, 300))));
    s.delay = null;
    await act(async () => held.forEach(go => go()));
    await waitFor(() => expect(grid().gridSelection?.current?.cell).toEqual([0, 4]));
  });

  it("on a sheet with a pivot too, a ?comment= link selects the table and its row, not the pivot or the cell", async () => {
    const s = withTable(new RowCommentsServer());
    const [tab] = s.workbook.doc.tabs!;
    tab!.objects!.unshift({ type: "pivot", id: "p1", name: "Pivot 1", anchor: { r: 0, c: 6 }, viz: { source: { tab: "o1" }, viz_type: "pivot_table", params: {}, filters: [] } } as never);
    s.db.keys.o1 = ["order_id"];
    const t = s.db.add("o1", ["order_id"], ["1004"], "linked");
    open(s, `/explore/${WS}/sheets/${WORKBOOK}?comment=${t.id}`);
    await ready();
    expect(await screen.findByText("linked")).toBeInTheDocument();
    await waitFor(() => expect(grid().gridSelection?.current?.cell).toEqual([0, 4]));
    await act(async () => void (await new Promise(r => setTimeout(r, 100))));
    expect(grid().gridSelection?.current?.cell).toEqual([0, 4]);
  });

  it("the menu keys open the row's menu from the rows, not from the caption's own menu", async () => {
    h.perms.add("sheet:export");
    const s = withTable(new RowCommentsServer());
    s.db.keys.o1 = ["order_id"];
    open(s);
    await ready();
    fireEvent.pointerDown(document.querySelector("[data-object-id='o1']")!);
    await menuReady();
    await pick(2);
    const caption = await screen.findByRole("button", { name: "Actions for Orders" });
    fireEvent.keyDown(caption, { key: "F10", shiftKey: true });
    await userEvent.click(caption);
    const extract = await screen.findByRole("menuitem", { name: "Extract to cells…" });
    fireEvent.keyDown(extract, { key: "F10", shiftKey: true });
    expect(screen.queryByRole("menuitem", { name: "Comment on this row" })).toBeNull();
    await userEvent.keyboard("{Escape}");
    fireEvent.keyDown(document.querySelector("[data-name='table-object']")!, { key: "F10", shiftKey: true });
    expect(await screen.findByRole("menuitem", { name: "Comment on this row" })).toBeInTheDocument();
    // The column of that cell has a menu of its own, which without comments these keys open.
    await userEvent.click(screen.getByRole("menuitem", { name: "Column order_id…" }));
    expect(await screen.findByRole("menu", { name: "Column order_id" })).toBeInTheDocument();
  });
});

it("a server without row comments: no menu, no button, no error", async () => {
  const s = new RowCommentsServer();
  s.refuse = () => ({ status: 501, body: { error: "no", code: "not_implemented" } });
  open(s);
  await loaded();
  await act(async () => { await new Promise(r => setTimeout(r, 100)); });
  expect(grid().onCellContextMenu).toBeUndefined();
  expect(screen.queryByRole("button", { name: /^Comments/ })).toBeNull();
  expect(screen.queryByRole("alert")).toBeNull();
});
