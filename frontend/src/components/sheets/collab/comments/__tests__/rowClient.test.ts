import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { WORKBOOK, WS } from "../../../grid/__tests__/fakeSheetsServer";
import { createRowCommentsClient, RowPeople, TOO_MANY_WAIT_MS, TYPING_PAUSE_MS, type RowTable } from "../rowClient";
import { rowAnchor } from "../rowKey";
import { RowCommentsServer } from "./fakeRowComments";

let server: RowCommentsServer;
let session: string | null = "s1";
const table: RowTable = { ws: WS, workbookId: WORKBOOK, object: "o1", session: () => session };
beforeEach(() => {
  session = "s1";
  server = new RowCommentsServer();
  server.db.keys.o1 = ["order_id"];
  server.installFetch(vi.stubGlobal);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
const lists = () => server.calls.filter(c => c.route === "GET comments/rows").map(c => new URLSearchParams(c.url.split("?")[1]).get("session"));

describe("the threads of a table's rows", () => {
  it("go with the table's session, and with an empty one when it opened without", async () => {
    await createRowCommentsClient(table).list({ status: "open" });
    session = null;
    await createRowCommentsClient(table).list({ status: "open" });
    expect(lists()).toEqual(["s1", ""]);
  });

  it("an expired session is asked once more without one; the table is not opened again", async () => {
    server.db.add("o1", ["order_id"], ["1001"], "hi");
    server.refuse = route => (route === "GET comments/rows" && lists().length === 1 ? { status: 410, body: { error: "old", code: "session_expired" } } : null);
    const page = await createRowCommentsClient(table).list({ status: "open" });
    expect(page.threads).toHaveLength(1);
    expect(lists()).toEqual(["s1", ""]);
    expect(server.opens).toBe(0);
  });

  it("open and resolved come from one read, and a change reads again", async () => {
    server.db.add("o1", ["order_id"], ["1001"], "open one");
    server.db.add("o1", ["order_id"], ["1002"], "done", undefined, true);
    const client = createRowCommentsClient(table);
    const open = await client.list({ status: "open" });
    const resolved = await client.list({ status: "resolved" });
    expect([open, resolved].map(p => p.threads.map(t => t.comments[0]!.body))).toEqual([["open one"], ["done"]]);
    expect(lists()).toHaveLength(1);
    await client.resolve(open.threads[0]!.id, true);
    expect((await client.list({ status: "resolved" })).threads).toHaveLength(2);
    expect(lists()).toHaveLength(2);
  });

  it.each([
    [403, "source_forbidden"],
    [404, "not_found"],
    [500, undefined],
    [503, "sheets_not_enabled"],
  ])("a %i keeps no thread read before: it answers as rows that cannot be looked up", async (status, code) => {
    server.refuse = () => ({ status, body: { error: "server words", code } });
    expect(await createRowCommentsClient(table).list({ status: "open" })).toEqual({ threads: [], next: null, open_count: 0, unavailable: true });
  });

  it("no row key is an empty list, a 501 is thrown for the screen to hide all of it", async () => {
    server.db.keys = {};
    expect(await createRowCommentsClient(table).list({ status: "open" })).toEqual({ threads: [], next: null, open_count: 0 });
    server.refuse = () => ({ status: 501, body: { error: "no", code: "not_implemented" } });
    await expect(createRowCommentsClient(table).list({ status: "open" })).rejects.toBeInstanceOf(ApiError);
  });
});

describe("who can be mentioned on a row", () => {
  const asks = () => server.calls.filter(c => c.route.endsWith("mention-candidates"));
  const anchor = (s: string) => rowAnchor("o1", s, ["order_id"], { order_id: "1007" });
  const settle = (ms: number) => vi.advanceTimersByTimeAsync(ms);
  beforeEach(() => {
    vi.useFakeTimers();
  });

  it("asks once after a pause in typing, in the body: no key value is in a URL", async () => {
    const find = new RowPeople(table).forAnchor(anchor);
    const last = ["l", "la", "lam"].map(q => {
      const ctl = new AbortController();
      const answer = find(q, ctl.signal);
      answer.catch(() => undefined);
      return { ctl, answer };
    });
    last[0]!.ctl.abort();
    last[1]!.ctl.abort();
    await settle(TYPING_PAUSE_MS - 1);
    expect(asks()).toEqual([]);
    await settle(1);
    expect((await last[2]!.answer)!.map(p => p.name)).toEqual(["Lâm Phạm"]);
    expect(asks()).toHaveLength(1);
    expect(asks()[0]!.body).toEqual({ q: "lam", anchor: { kind: "table_row", object: "o1", session: "s1", key: ["1007"], column: null } });
    expect(server.calls.map(c => c.url).join()).not.toContain("1007");
  });

  it("a reply asks with the thread alone; a known answer is not asked again", async () => {
    const people = new RowPeople(table);
    const signal = new AbortController().signal;
    const first = people.forThread("th1")("lan", signal);
    await settle(TYPING_PAUSE_MS);
    await first;
    await people.forThread("th1")("LAN", signal);
    expect(asks().map(a => a.body)).toEqual([{ q: "lan", thread: "th1" }]);
  });

  it("too many calls: every box waits, then the question is asked again, and none of it is an error", async () => {
    let refuse = true;
    server.refuse = () => (refuse ? { status: 429, body: { error: "slow down", code: "rate_limited" } } : null);
    const people = new RowPeople(table);
    const one = people.forAnchor(anchor)("lan", new AbortController().signal);
    await settle(TYPING_PAUSE_MS);
    expect(asks()).toHaveLength(1);
    refuse = false;
    const other = people.forThread("th1")("minh", new AbortController().signal);
    await settle(TOO_MANY_WAIT_MS - 1);
    expect(asks()).toHaveLength(1);
    await settle(TYPING_PAUSE_MS + 1);
    expect((await one)!.map(p => p.name)).toEqual(["Lan Trần"]);
    expect((await other)!.map(p => p.name)).toEqual(["Minh Đỗ"]);
  });

  it("a row or thread that is not there offers nobody; a 501 switches the list off; another failure is thrown", async () => {
    const ask = async (reply: { status: number; code: string }) => {
      server.refuse = () => ({ status: reply.status, body: { error: "x", code: reply.code } });
      const answer = new RowPeople(table).forAnchor(anchor)("a", new AbortController().signal).catch((e: unknown) => e);
      await settle(TYPING_PAUSE_MS);
      return answer;
    };
    expect(await ask({ status: 404, code: "row_not_found" })).toEqual([]);
    expect(await ask({ status: 404, code: "comment_gone" })).toEqual([]);
    expect(await ask({ status: 501, code: "not_implemented" })).toBeNull();
    expect(await ask({ status: 500, code: "internal" })).toBeInstanceOf(ApiError);
  });
});
