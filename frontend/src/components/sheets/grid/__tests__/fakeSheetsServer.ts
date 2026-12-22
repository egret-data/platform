/**
 * An in-memory stand-in for the S1 sheets bootstrap and window routes (spec §6),
 * installed into `fetch` for the `ServerWindowSource` tests. It answers the two
 * routes the source calls and keeps what it was asked, so a test can assert on
 * the requests themselves (merged ranges, the session handed out, `limit`).
 *
 * Pure: `handle(method, url, body)` returns a reply; `installFetch` wires it in.
 */
import type { Cell, SheetColumnMeta, WindowRequest } from "@/api/generated/model";

export const WS = "acme";
export const WORKBOOK = "wb1";
export const TAB = "t1";
export const BASE = `/api/v1/ws/${WS}/sheets/${WORKBOOK}/tabs/${TAB}`;

export interface Reply {
  status: number;
  body?: unknown;
  headers?: Record<string, string>;
}

export const COLUMNS: readonly SheetColumnMeta[] = [
  { id: "order_id", title: "order_id", type: "n", key: true, masked: false },
  { id: "status", title: "status", type: "s", key: false, masked: false },
  { id: "paid", title: "paid", type: "b", key: false, masked: false },
  { id: "day", title: "day", type: "d", key: false, masked: false },
  { id: "created", title: "created", type: "ts", key: false, masked: false },
];

export interface IssuedRequest {
  method: string;
  path: string;
  body?: unknown;
  signal: AbortSignal | null;
}

export class FakeSheetsServer {
  columns: readonly SheetColumnMeta[] = COLUMNS;
  total: number | null = 1000;
  totalExact = true;
  dataAsOf = "2026-12-22T07:45:00Z";
  /** Sessions handed out so far, oldest first; each `open` appends one. */
  sessions: string[] = [];
  opens = 0;
  /** Every window body the source sent, in order. */
  windows: WindowRequest[] = [];
  /** Every request the generated client made, with the signal `apiFetch` received. */
  requests: IssuedRequest[] = [];
  /** Awaited before a window reply, for the in-flight abort test. */
  windowReplyDelay: (() => Promise<void>) | null = null;
  /** Overrides the open reply for a call (1-based); `null` keeps the default. */
  onOpen: ((call: number) => Reply | null) | null = null;
  /** Overrides the window reply for a call (1-based); `null` keeps the default. */
  onWindow: ((call: number, request: WindowRequest) => Reply | null) | null = null;
  /**
   * Answers every window after this many calls with a 500 `retry_storm`, so a
   * source that retries forever fails fast instead of starving the event loop
   * (and with it the test timeout).
   */
  maxWindowCalls: number | null = null;

  /** The cell the default window body carries at a row and column. */
  cellAt(row: number, col: number): Cell {
    switch (col) {
      case 0:
        // Longer than 2^53 with a scale: `Number` would lose both the digits and the scale.
        return { t: "n", v: row === 0 ? "12345678901234567890.10" : String(row * 10 + 1) };
      case 1:
        return { t: "s", v: `status-${row % 3}` };
      case 2:
        return { t: "b", v: row % 2 === 0 };
      case 3:
        return { t: "d", v: `2026-01-${String((row % 28) + 1).padStart(2, "0")}` };
      case 4:
        return { t: "ts", v: "2026-12-22T07:45:00Z" };
      default:
        return { t: "null" };
    }
  }

  handle(method: string, url: string, body?: unknown): Reply {
    const [path] = url.split("?");
    if (method === "POST" && path === `${BASE}/open`) {
      this.opens += 1;
      const session = `s${this.opens}`;
      this.sessions.push(session);
      const override = this.onOpen?.(this.opens) ?? null;
      if (override) return override;
      return {
        status: 200,
        body: { session, columns: this.columns, data_as_of: this.dataAsOf, pinned: true },
      };
    }
    if (method === "POST" && path === `${BASE}/window`) {
      const request = body as WindowRequest;
      this.windows.push(request);
      if (this.maxWindowCalls !== null && this.windows.length > this.maxWindowCalls) {
        return { status: 500, body: { error: "the test server saw too many window calls", code: "retry_storm" } };
      }
      const override = this.onWindow?.(this.windows.length, request) ?? null;
      if (override) return override;
      if (!Number.isInteger(request.limit) || request.limit < 1 || request.limit > 500) {
        return { status: 400, body: { error: "limit must be between 1 and 500", code: "invalid_input" } };
      }
      const offset = Math.max(0, request.offset);
      const end = Math.min(offset + request.limit, this.total ?? offset + request.limit);
      const rows: Cell[][] = [];
      for (let row = offset; row < end; row += 1) {
        rows.push(this.columns.map((_, col) => this.cellAt(row, col)));
      }
      return {
        status: 200,
        body: {
          offset,
          rows,
          total: this.total,
          total_exact: this.totalExact,
          session: request.session ?? null,
          data_as_of: this.dataAsOf,
        },
      };
    }
    return { status: 404, body: { error: `the fake sheets server does not handle ${method} ${path}` } };
  }

  /** Install into `fetch` (vitest). `stub` is `vi.stubGlobal`. */
  installFetch(stub: (name: "fetch", value: unknown) => void): void {
    stub("fetch", async (input: string, init?: RequestInit) => {
      const method = (init?.method ?? "GET").toUpperCase();
      const text = typeof init?.body === "string" ? init.body : undefined;
      const body = text === undefined ? undefined : JSON.parse(text);
      this.requests.push({ method, path: String(input), body, signal: init?.signal ?? null });
      const reply = this.handle(method, String(input), body);
      if (String(input).endsWith("/window") && this.windowReplyDelay !== null) await this.windowReplyDelay();
      return new Response(reply.body === undefined ? null : JSON.stringify(reply.body), {
        status: reply.status,
        headers: { "content-type": "application/json", ...(reply.headers ?? {}) },
      });
    });
  }
}
