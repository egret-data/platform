import type { Cell } from "../../../grid/source/CellSource";
import type { CommentThread, SheetTab } from "@/api/generated/model";
import { FakeSheetsServer, WB_URL, type Reply } from "../../../grid/__tests__/fakeSheetsServer";

/** What all people of the workbook share: the row key of each table and the threads on its rows. */
export class RowCommentsDb {
  keys: Record<string, string[]> = {};
  threads: (CommentThread & { object: string })[] = [];
  private seq = 0;

  add(object: string, columns: string[], values: string[], body: string, author = { id: "u2", name: "Lan" }, resolved = false): CommentThread {
    this.seq += 1;
    const at = `2026-12-25T09:${String(this.seq).padStart(2, "0")}:00Z`;
    const mine = author.id === "u1";
    const t = {
      object,
      id: `aaaaaaaa-aaaa-4aaa-8aaa-${String(this.seq).padStart(12, "0")}`,
      anchor: { kind: "table_row" as const, tab: object, r: null, c: null, column: null, row: null, detached: null, key: { columns, values } },
      resolved: resolved ? { by: author, at } : null,
      comments: [{ id: `c${this.seq}`, author, body, mentions: [], created_at: at, edited_at: null, deleted: false, can: { edit: mine, delete: mine } }],
      can: { reply: true, resolve: true },
      created_at: at,
      last_at: at,
    };
    this.threads.unshift(t);
    return t;
  }
}

/**
 * The sheets server of one person: they see only some rows of each table (`sees`, by order number), and so only the comments on
 * those (spec §7.2). Order `n` has the id 1000 + n. Rows, row keys, row comments and row mentions are answered here.
 */
export class RowCommentsServer extends FakeSheetsServer {
  sees: (order: number) => boolean = () => true;
  orders = 60;
  canComment = true;
  /** Answers every comments/rows call like an engine that cannot be asked. */
  unavailable = false;
  /** One reply per call, for the route named "METHOD tail"; null keeps the default. */
  refuse: (route: string, body: unknown) => Reply | null = () => null;
  people = [
    { id: "aaaaaaaa-0000-4000-8000-000000000001", name: "Lan Trần", hint: null },
    { id: "aaaaaaaa-0000-4000-8000-000000000002", name: "Lâm Phạm", hint: null },
    { id: "aaaaaaaa-0000-4000-8000-000000000003", name: "Minh Đỗ", hint: null },
  ];
  /** Every call of the routes of this file, with its whole URL. */
  calls: { route: string; url: string; body: unknown }[] = [];

  constructor(readonly db = new RowCommentsDb()) {
    super();
    this.total = null;
    this.syncTotal();
  }

  /** After `sees` or `orders` changed. */
  syncTotal(): void {
    this.total = this.mine().length;
  }
  private mine(): number[] {
    return Array.from({ length: this.orders }, (_, n) => n).filter(n => this.sees(n));
  }

  override cellAt(row: number, col: number): Cell {
    const order = this.mine()[row] ?? 0;
    return col === 0 ? { t: "n", v: String(1000 + order) } : super.cellAt(order, col);
  }

  private seesKey(t: CommentThread): boolean {
    const key = t.anchor.key!;
    const at = key.columns.indexOf("order_id");
    return at < 0 || this.sees(Number(key.values[at]) - 1000);
  }

  private sortedDesc(object: string): boolean {
    const tab = this.workbook.doc.tabs?.find((t: SheetTab) => t.key === object);
    return tab?.sort?.[0]?.dir === "desc";
  }

  override handle(method: string, url: string, body?: unknown, headers: Headers = new Headers()): Reply {
    const [path, query = ""] = url.split("?");
    const tail = path!.startsWith(`${WB_URL}/`) ? path!.slice(WB_URL.length + 1) : null;
    const q = new URLSearchParams(query);
    if (tail !== null && /^(comments|mention-candidates|tables\/)/.test(tail)) {
      const route = `${method} ${tail}`;
      this.calls.push({ route, url, body });
      return this.refuse(route, body) ?? this.answer(method, tail, q, body);
    }
    return super.handle(method, url, body, headers);
  }

  private answer(method: string, tail: string, q: URLSearchParams, body: unknown): Reply {
    const gone: Reply = { status: 404, body: { error: "gone", code: "comment_gone" } };
    const key = /^tables\/([^/]+)\/row-key$/.exec(tail);
    if (key !== null) {
      if (method === "PUT") this.db.keys[key[1]!] = (body as { columns: string[] }).columns;
      return { status: 200, body: { columns: this.db.keys[key[1]!] ?? [] } };
    }
    if (tail === "comments/rows") {
      const object = q.get("object")!;
      if ((this.db.keys[object] ?? []).length === 0) return { status: 409, body: { error: "no key", code: "row_key_missing" } };
      if (this.unavailable) return { status: 200, body: { threads: [], next: null, open_count: 0, unavailable: true } };
      const mine = this.mine();
      const seen = this.db.threads.filter(t => t.object === object && this.seesKey(t));
      // As the server: a place only in a sorted or filtered table that opened with a session.
      const place = (t: CommentThread) => (q.get("session") === "" || !this.sortedDesc(object) ? null : mine.length - 1 - mine.indexOf(Number(t.anchor.key!.values[0]) - 1000));
      return { status: 200, body: { threads: seen.map(t => ({ ...t, anchor: { ...t.anchor, row: place(t) } })), next: null, open_count: seen.filter(t => t.resolved === null).length } };
    }
    if (tail === "mention-candidates" && method === "POST") {
      const plain = (s: string) => s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
      const wanted = plain((body as { q?: string | null }).q ?? "");
      return { status: 200, body: { people: this.people.filter(p => plain(p.name).includes(wanted)) } };
    }
    if (tail === "comments" && method === "GET") return { status: 200, body: { threads: [], next: null, open_count: 0 } };
    if (tail === "comments" && method === "POST") {
      const { anchor, body: text } = body as { anchor: { object: string; key: string[] }; body: string };
      return { status: 201, body: this.db.add(anchor.object, this.db.keys[anchor.object]!, anchor.key, text, { id: "u1", name: "Ada" }) };
    }
    const [, id, what] = tail.split("/");
    const t = this.db.threads.find(x => x.id === id && this.seesKey(x));
    if (t === undefined) return gone;
    if (method === "GET") return { status: 200, body: t };
    if (what === "resolve" || (body as { resolved?: boolean } | undefined)?.resolved !== undefined) {
      t.resolved = (body as { resolved: boolean }).resolved ? { by: { id: "u1", name: "Ada" }, at: "2026-12-25T12:00:00Z" } : null;
      return { status: 200, body: t };
    }
    const c = { id: `r${t.comments.length}`, author: { id: "u1", name: "Ada" }, body: (body as { body: string }).body, mentions: [], created_at: "2026-12-25T12:00:00Z", edited_at: null, deleted: false, can: { edit: true, delete: true } };
    t.comments.push(c);
    return { status: 201, body: c };
  }
}
