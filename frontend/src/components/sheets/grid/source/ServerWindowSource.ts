import { ApiError } from "@/api/client";
import { sheetsCountRows, sheetsFindEdge, sheetsGetSettings, sheetsOpenTab, sheetsReadWindow, sheetsSummarizeColumn } from "@/api/generated/sheets/sheets";
import type {
  CondSkip,
  CondStyle,
  ColumnType,
  CountResponse,
  EdgeDir,
  EdgeResponse,
  OpenTabResponse,
  RowsRange,
  SheetColumnMeta,
  SummaryResponse,
  WindowBuilding,
  WindowResponse,
} from "@/api/generated/model";
import { retryMovedOn } from "../sheet/readRetry";
import type { Cell, CellSource } from "./CellSource.js";

/** Spec §6: one window request reads at most this many rows (the workspace's `window_max_rows` can only lower it). */
export const MAX_WINDOW_ROWS = 500;
/** Rows below this may be read without an order, on a source that has none (`FIRST_SCREEN_ROWS` in the server's `window.rs`). */
const FIRST_SCREEN_ROWS = 500;

/** How long the build bar stays after its only read is aborted, so the read that replaces it can join. */
const BUILDING_GRACE_MS = 300;

/** Waited before retrying a `202 building` window that sends no `Retry-After`. */
export const DEFAULT_RETRY_AFTER_MS = 500;

/** Total time one window read waits on `202 building` replies before it gives up. */
export const MAX_BUILD_WAIT_MS = 60_000;

/** The least wait between `202 building` attempts: `Retry-After: 0` (or a past date) must not spin the loop. */
export const MIN_RETRY_AFTER_MS = 250;

/** `202 building` replies one request takes before it gives up, whatever `Retry-After` says. */
export const MAX_BUILD_ATTEMPTS = 120;

/** The count route's patience: past this the footer says the count is unavailable and the grid keeps working. */
export const COUNT_TIMEOUT_MS = 30_000;

export type CountState = "pending" | "done" | "unavailable";

const DEFAULT_WIDTHS: Record<ColumnType, number> = { n: 110, s: 140, b: 80, d: 110, ts: 170 };

type ColumnHeader = CellSource["columns"][number];
const NO_SKIPS: readonly CondSkip[] = [];
type Listener = (rows: { from: number; to: number }) => void;

export interface ServerWindowSourceOptions {
  ws: string;
  workbookId: string;
  tab: string;
  /** Rows kept in memory; the oldest go first (default 20,000, as the S0 fake source). */
  maxCachedRows?: number;
  /** Waits between a `202 building` reply and its retry; a test injects it to avoid real timers. */
  sleep?: (ms: number, signal: AbortSignal) => Promise<void>;
  /** Every `202 building` reply's progress, so the screen can say what it is waiting for. */
  onProgress?: (building: WindowBuilding) => void;
  /** Every open reply, also of an open the source made on its own after a 410: the columns and the "Data as of" time may differ. */
  onOpen?: (opened: OpenTabResponse) => void;
  /** How long the count route may take before it is given up on (default `COUNT_TIMEOUT_MS`). */
  countTimeoutMs?: number;
  /** Ask again quietly when a save of the workbook lands during a read (409 `version_conflict`), before the error is thrown. */
  retryMovedOn?: boolean;
}

interface PendingRequest {
  from: number;
  to: number;
  signal?: AbortSignal;
  resolve: () => void;
  reject: (reason: unknown) => void;
  settled: boolean;
}

interface PlannedWindow {
  from: number;
  to: number;
  owners: PendingRequest[];
}

function abortError(): Error {
  return new DOMException("The operation was aborted.", "AbortError");
}

/** By name: an `AbortError` DOMException need not be an `Error` of this realm (jsdom's is not). */
function isAbortError(error: unknown): boolean {
  return typeof error === "object" && error !== null && (error as { name?: unknown }).name === "AbortError";
}

function isSessionExpired(error: unknown): boolean {
  return error instanceof ApiError && error.status === 410 && error.code === "session_expired";
}

/** A 400 `invalid_input` on `limit`: the window asked for more rows than the workspace allows. */
function isLimitRefusal(error: unknown): boolean {
  if (!(error instanceof ApiError) || error.status !== 400 || error.code !== "invalid_input") return false;
  const details = (error.body as { details?: { field?: unknown } | null } | undefined)?.details;
  return details?.field === "limit";
}

/** `Retry-After` is either a delay in seconds or an HTTP date; never less than `MIN_RETRY_AFTER_MS`. */
function retryAfterMs(value: string | null): number {
  if (value === null) return DEFAULT_RETRY_AFTER_MS;
  const seconds = Number(value);
  if (value.trim() !== "" && Number.isFinite(seconds) && seconds >= 0) return Math.max(MIN_RETRY_AFTER_MS, Math.round(seconds * 1000));
  const at = Date.parse(value);
  if (!Number.isNaN(at)) return Math.max(MIN_RETRY_AFTER_MS, at - Date.now());
  return DEFAULT_RETRY_AFTER_MS;
}

function sleepMs(ms: number, signal: AbortSignal): Promise<void> {
  if (ms <= 0) return Promise.resolve();
  return new Promise<void>((resolve, reject) => {
    if (signal.aborted) {
      reject(abortError());
      return;
    }
    const onAbort = () => {
      clearTimeout(timer);
      reject(abortError());
    };
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

/**
 * Merges overlapping or contiguous requests, then splits the span at the window cap.
 *
 * Where a source has no order (StarRocks, or no orderable column) two statements over the first rows may disagree and a
 * row could show twice or never; where it has one, each statement over them reads the whole table, so one is cheaper. `firstScreen` is their number: a request that starts among them is widened to all of
 * them, in one statement. When they are loaded (`firstScreenLoaded`) they are not read again.
 */
function planWindows(requests: readonly PendingRequest[], maxRows: number, firstScreen: number, firstScreenLoaded: boolean): PlannedWindow[] {
  const sorted = requests
    .map(owner => {
      if (owner.from >= firstScreen) return { owner, from: owner.from, to: owner.to };
      return firstScreenLoaded ? { owner, from: firstScreen, to: owner.to } : { owner, from: 0, to: Math.max(owner.to, firstScreen) };
    })
    .filter(span => span.from < span.to)
    .sort((a, b) => a.from - b.from || a.to - b.to);
  const merged: PlannedWindow[] = [];
  for (const request of sorted) {
    const last = merged[merged.length - 1];
    if (last !== undefined && request.from <= last.to) {
      last.to = Math.max(last.to, request.to);
      last.owners.push(request.owner);
    } else {
      merged.push({ from: request.from, to: request.to, owners: [request.owner] });
    }
  }
  const planned: PlannedWindow[] = [];
  for (const span of merged) {
    for (let from = span.from; from < span.to; from += maxRows) {
      const to = Math.min(span.to, from + maxRows);
      planned.push({ from, to, owners: span.owners.filter(owner => owner.from < to && owner.to > from) });
    }
  }
  return planned;
}

function headerOf(column: SheetColumnMeta): ColumnHeader {
  return { id: column.id, title: column.title, width: DEFAULT_WIDTHS[column.type], holds: `${column.type}${column.masked === true ? " masked" : ""}` };
}

/**
 * The S0 `CellSource` over the S1 window API (spec §6): opens the tab once for a
 * session, then reads windows of at most 500 rows, merging the ranges the grid
 * asks for in the same tick into one request.
 *
 * A window that is still building (`202 building`) is retried after its
 * `Retry-After`, reporting progress; a `410 session_expired` re-opens the tab
 * once before the error reaches the caller.
 */
export class ServerWindowSource implements CellSource {
  private readonly ws: string;
  private readonly workbookId: string;
  private readonly tab: string;
  private readonly maxCachedRows: number;
  private readonly wait: (ms: number, signal: AbortSignal) => Promise<void>;
  private readonly onProgress: ((building: WindowBuilding) => void) | undefined;
  private readonly onOpen: ((opened: OpenTabResponse) => void) | undefined;
  private readonly cache = new Map<number, Cell[]>();
  /** What a table's rules set on the cells of a kept row (G7b): it comes and goes with the row's values. */
  private readonly conds = new Map<number, Map<number, CondStyle>>();
  private skippedRules: readonly CondSkip[] = NO_SKIPS;
  private readonly listeners = new Set<Listener>();
  private readonly buildingListeners = new Set<() => void>();
  /** Requests now waiting on `202 building`, and the latest progress (0..1) any of them was told. */
  private buildingCalls = 0;
  private buildProgress: number | null = null;
  private maxRows = MAX_WINDOW_ROWS;
  private batch: PendingRequest[] = [];
  private flushScheduled = false;
  private opening: Promise<OpenTabResponse> | null = null;
  private windowLimit: Promise<void> | null = null;
  private sessionToken: string | null = null;
  private dataAsOfValue: string | null = null;
  private total: number | null = null;
  private header: readonly ColumnHeader[] = [];
  /** Counts the opens that changed the columns: a row's cells are in the column order of the open it was read under. */
  private columnsRev = 0;
  /** Counts the opens, and names the one whose first screen is loaded whole. */
  private opens = 0;
  private firstScreenOf: number | null = null;
  private readonly countTimeoutMs: number;
  private countStatus: CountState = "pending";
  private readonly movedOnRetry: boolean;
  /** Aborted by `dispose`: nothing of this source reaches the server or the screen any more. */
  private readonly life = new AbortController();
  private counting = false;
  private loadedEnd = 0;
  private readonly totalListeners = new Set<() => void>();

  constructor(options: ServerWindowSourceOptions) {
    this.ws = options.ws;
    this.workbookId = options.workbookId;
    this.tab = options.tab;
    this.maxCachedRows = options.maxCachedRows ?? 20_000;
    this.wait = options.sleep ?? sleepMs;
    this.onProgress = options.onProgress;
    this.onOpen = options.onOpen;
    this.countTimeoutMs = options.countTimeoutMs ?? COUNT_TIMEOUT_MS;
    this.movedOnRetry = options.retryMovedOn === true;
  }

  /** The screen let go of this source: its reads end and its rows are dropped. The session ends by itself on the server. */
  dispose(): void {
    this.life.abort();
    this.listeners.clear();
    this.totalListeners.clear();
    this.buildingListeners.clear();
    this.cache.clear();
    this.conds.clear();
  }

  private send<T>(run: () => Promise<T>, signal: AbortSignal): Promise<T> {
    return this.movedOnRetry ? retryMovedOn(run, signal) : run();
  }

  /**
   * What the grid sizes itself by: the real total once known, else enough rows to ask for the first window and,
   * after a full window, one more window beyond what is loaded. Never 0, so an unknown total never hides the rows.
   */
  rowEstimate(): number {
    if (this.total !== null) return this.total;
    return this.loadedEnd === 0 ? this.maxRows : this.loadedEnd + this.maxRows;
  }

  /** `pending` until the count route answers; `unavailable` when it failed or timed out. */
  countState(): CountState {
    return this.countStatus;
  }

  /** Fires when the total, the estimate or the count state changes. */
  subscribeTotal(onChange: () => void): () => void {
    this.totalListeners.add(onChange);
    return () => {
      this.totalListeners.delete(onChange);
    };
  }

  private notifyTotal(): void {
    for (const listener of this.totalListeners) listener();
  }

  /** One count per source (a sort or filter opens a new source with its own session); the grid never waits on it. */
  private startCount(): void {
    if (this.counting || this.life.signal.aborted) return;
    this.counting = true;
    const controller = new AbortController();
    const end = () => controller.abort();
    this.life.signal.addEventListener("abort", end, { once: true });
    const timer = setTimeout(() => controller.abort(), this.countTimeoutMs);
    const timedOut = new Promise<never>((_, reject) => {
      controller.signal.addEventListener("abort", () => reject(abortError()), { once: true });
    });
    const counted = this.call<CountResponse>(
      "count",
      session => sheetsCountRows(this.ws, this.workbookId, this.tab, { session }, { signal: controller.signal }),
      controller.signal,
    );
    void Promise.race([counted, timedOut])
      .then(reply => {
        if (typeof reply.total === "number" && Number.isInteger(reply.total) && reply.total >= 0) {
          this.total = reply.total;
          this.countStatus = "done";
        } else {
          this.countStatus = "unavailable";
        }
      })
      .catch(() => {
        this.countStatus = "unavailable";
      })
      .finally(() => {
        clearTimeout(timer);
        this.life.signal.removeEventListener("abort", end);
        controller.abort();
        this.notifyTotal();
      });
  }

  get columns(): readonly ColumnHeader[] {
    return this.header;
  }

  rowCount(): number | null {
    return this.total;
  }

  dataAsOf(): string | null {
    return this.dataAsOfValue;
  }

  /** The open reply's session, as the window and count requests carry it. */
  session(): string | null {
    return this.sessionToken;
  }

  /** The numbers of the rows held now. */
  loadedRows(): Iterable<number> {
    return this.cache.keys();
  }

  peek(row: number, col: number): Cell | undefined {
    if (!Number.isInteger(row) || !Number.isInteger(col)) return undefined;
    if (row < 0 || col < 0 || col >= this.header.length) return undefined;
    if (this.total !== null && row >= this.total) return undefined;
    return this.cache.get(row)?.[col];
  }

  /** What the table's rules set on the cell for this viewer. */
  condAt(row: number, col: number): CondStyle | undefined {
    return this.conds.get(row)?.get(col);
  }

  /** The rules that did not run for this viewer, as the last window said. */
  condSkipped(): readonly CondSkip[] {
    return this.skippedRules;
  }

  /**
   * Opens the tab (once; a second call shares the first reply) so the screen can
   * render the columns before it asks for rows.
   */
  open(): Promise<OpenTabResponse> {
    if (this.opening === null) {
      this.opening = this.openTab().catch((error: unknown) => {
        this.opening = null;
        throw error;
      });
    }
    return this.opening;
  }

  ensure(offset: number, limit: number, signal?: AbortSignal): Promise<void> {
    if (signal?.aborted === true || this.life.signal.aborted) return Promise.reject(abortError());
    const rawFrom = Math.floor(offset);
    const rawTo = rawFrom + Math.max(0, Math.floor(limit));
    const from = Math.max(0, rawFrom);
    const to = this.total === null ? rawTo : Math.min(this.total, rawTo);
    if (from >= to) return Promise.resolve();

    return new Promise<void>((resolve, reject) => {
      this.batch.push({ from, to, signal, resolve, reject, settled: false });
      this.scheduleFlush();
    });
  }

  /** Progress (0..1) of the window index the server is building for this tab, or null when nothing waits on one. */
  building(): number | null {
    return this.buildProgress;
  }

  subscribeBuilding(onChange: () => void): () => void {
    this.buildingListeners.add(onChange);
    return () => {
      this.buildingListeners.delete(onChange);
    };
  }

  private setBuilding(progress: number | null): void {
    if (progress === this.buildProgress) return;
    this.buildProgress = progress;
    for (const listener of this.buildingListeners) listener();
  }

  subscribe(onChange: Listener): () => void {
    this.listeners.add(onChange);
    return () => {
      this.listeners.delete(onChange);
    };
  }

  private scheduleFlush(): void {
    if (this.flushScheduled) return;
    this.flushScheduled = true;
    queueMicrotask(() => {
      this.flushScheduled = false;
      this.flush();
    });
  }

  private flush(): void {
    const batch = this.batch;
    this.batch = [];
    const live: PendingRequest[] = [];
    for (const request of batch) {
      if (request.signal?.aborted === true) this.settle(request, abortError());
      else live.push(request);
    }
    if (live.length === 0) return;
    void this.loadAll(live);
  }

  /**
   * Takes the workspace's `window_max_rows` as the window size, never above `MAX_WINDOW_ROWS`. A setting that cannot be
   * read leaves the size as it was: the server's 400 on `limit` is then handled by `readWindow`.
   */
  private async readWindowLimit(): Promise<void> {
    try {
      const response = await sheetsGetSettings(this.ws);
      const max = response.status === 200 ? response.data.window_max_rows : null;
      if (typeof max === "number" && Number.isInteger(max) && max >= 1) this.maxRows = Math.min(MAX_WINDOW_ROWS, max);
    } catch {
      // Keep the current size.
    }
  }

  private async loadAll(requests: PendingRequest[]): Promise<void> {
    try {
      this.windowLimit ??= this.readWindowLimit();
      await Promise.all([this.open(), this.windowLimit]);
    } catch (error) {
      for (const request of requests) this.settle(request, error);
      return;
    }
    const firstScreen = this.firstScreenRows();
    const windows = planWindows(requests, this.maxRows, firstScreen, this.hasFirstScreen(firstScreen));
    const failures = new Map<PendingRequest, unknown>();
    for (const window of windows) {
      await this.loadWindow(window, failures);
    }
    for (const request of requests) {
      const failure = failures.get(request);
      if (failure === undefined) this.settle(request);
      else this.settle(request, failure);
    }
  }

  /** The rows to read in one statement; 0 when the workspace's `window_max_rows` is too small for it. */
  private firstScreenRows(): number {
    const rows = Math.min(this.total ?? FIRST_SCREEN_ROWS, FIRST_SCREEN_ROWS);
    return this.maxRows >= rows ? rows : 0;
  }

  /** Whether they were read since the last open and are still kept. */
  private hasFirstScreen(rows: number): boolean {
    if (this.firstScreenOf !== this.opens) return false;
    for (let row = 0; row < rows; row += 1) if (!this.cache.has(row)) return false;
    return true;
  }

  private async loadWindow(window: PlannedWindow, failures: Map<PendingRequest, unknown>): Promise<void> {
    const controller = new AbortController();
    // An owner that aborted while an earlier window loaded has no listener to fire any more.
    const owners = new Set(window.owners.filter(owner => owner.signal?.aborted !== true));
    for (const owner of window.owners) {
      if (!owners.has(owner)) this.settle(owner, abortError());
    }
    if (owners.size === 0) return;
    const detach: (() => void)[] = [];
    for (const owner of owners) {
      const signal = owner.signal;
      if (signal === undefined) continue;
      const onAbort = () => {
        owners.delete(owner);
        this.settle(owner, abortError());
        if (owners.size === 0) controller.abort();
      };
      signal.addEventListener("abort", onAbort, { once: true });
      detach.push(() => signal.removeEventListener("abort", onAbort));
    }
    try {
      if (controller.signal.aborted) return;
      await this.readWindow(window.from, window.to - window.from, controller.signal);
      if (controller.signal.aborted) return;
    } catch (error) {
      for (const owner of owners) {
        failures.set(owner, error);
        if (isAbortError(error)) this.settle(owner, error);
      }
    } finally {
      for (const stop of detach) stop();
    }
  }

  private async readWindow(from: number, limit: number, signal: AbortSignal): Promise<void> {
    let window: WindowResponse;
    let askedUnder = this.columnsRev;
    try {
      window = await this.call<WindowResponse>(
        "window",
        // The generated fetcher, not a hook: one abort signal per window request (FE-DATA-2 exception).
        session => {
          askedUnder = this.columnsRev;
          return sheetsReadWindow(this.ws, this.workbookId, this.tab, { offset: from, limit, session }, { signal });
        },
        signal,
      );
    } catch (error) {
      if (!isLimitRefusal(error)) throw error;
      // The setting was out of reach or has dropped since: read it again once, then read the same rows in smaller windows.
      await this.readWindowLimit();
      if (this.maxRows >= limit) throw error;
      const end = from + limit;
      for (let next = from; next < end; next += this.maxRows) {
        await this.readWindow(next, Math.min(this.maxRows, end - next), signal);
      }
      return;
    }
    // Another read opened the tab again meanwhile and the columns changed: these rows are in the old order.
    if (askedUnder !== this.columnsRev) return this.readWindow(from, limit, signal);
    this.applyWindow(window, limit);
    if (from === 0 && limit >= Math.min(this.total ?? FIRST_SCREEN_ROWS, FIRST_SCREEN_ROWS)) this.firstScreenOf = this.opens;
  }

  /**
   * Count, sum, avg, min and max of one column over the session's rows: a half-open `{from, to}` range
   * (at most 100,000 rows, server-checked) or `"all"`. Every figure but `count` stays a decimal string.
   */
  summary(column: string, rows: RowsRange | "all", signal?: AbortSignal): Promise<SummaryResponse> {
    const live = signal ?? new AbortController().signal;
    if (live.aborted) return Promise.reject(abortError());
    return this.withOpen(live, () =>
      this.call<SummaryResponse>(
        "summary",
        session => sheetsSummarizeColumn(this.ws, this.workbookId, this.tab, { session, column, rows }, { signal: live }),
        live,
      ),
    );
  }

  /** The Ctrl+Arrow target row from `fromRow` in one column (spec §6 `/edge`). */
  async edge(column: string, fromRow: number, dir: EdgeDir, signal?: AbortSignal): Promise<number> {
    const live = signal ?? new AbortController().signal;
    if (live.aborted) throw abortError();
    const reply = await this.withOpen(live, () =>
      this.call<EdgeResponse>(
        "edge",
        session => sheetsFindEdge(this.ws, this.workbookId, this.tab, { session, column, from_row: fromRow, dir }, { signal: live }),
        live,
      ),
    );
    if (!Number.isInteger(reply.row) || reply.row < 0) throw new Error(`the edge route answered row ${String(reply.row)}`);
    return reply.row;
  }

  private async withOpen<T>(signal: AbortSignal, run: () => Promise<T>): Promise<T> {
    await this.open();
    if (signal.aborted) throw abortError();
    return run();
  }

  /**
   * One session-bound request: a `202 building` reply is retried after its `Retry-After` (at least 250 ms,
   * reporting progress) for at most a minute and `MAX_BUILD_ATTEMPTS` replies in total; a `410 session_expired` re-opens the tab once and retries.
   */
  private async call<T>(
    route: string,
    send: (session: string | null) => Promise<{ status: number; data: unknown; headers: Headers }>,
    signal: AbortSignal,
  ): Promise<T> {
    let reopened = false;
    let waited = 0;
    let building = 0;
    // A request made while the index is building joins it, so a read the grid replaces (scrolling aborts the
    // old one) does not blink the bar off and on.
    let joined = this.buildProgress !== null;
    if (joined) this.buildingCalls += 1;
    let aborted = false;
    try {
      for (;;) {
        try {
          const response = await this.send(() => send(this.sessionToken), signal);
          if (response.status === 202) {
            const reply = response.data as WindowBuilding;
            this.onProgress?.(reply);
            if (!joined) {
              joined = true;
              this.buildingCalls += 1;
            }
            building += 1;
            const progress = typeof reply.progress === "number" && Number.isFinite(reply.progress) ? reply.progress : 0;
            this.setBuilding(Math.min(1, Math.max(0, progress)));
            const delay = retryAfterMs(response.headers.get("retry-after"));
            if (building >= MAX_BUILD_ATTEMPTS || waited + delay > MAX_BUILD_WAIT_MS) {
              throw new Error("The sorted view is still building after a minute. Try again later.");
            }
            waited += delay;
            await this.wait(delay, signal);
            continue;
          }
          if (response.status !== 200) throw new Error(`the ${route} route answered ${response.status}`);
          if (signal.aborted) throw abortError();
          return response.data as T;
        } catch (error) {
          if (!reopened && isSessionExpired(error)) {
            reopened = true;
            await this.reopen();
            if (signal.aborted) throw abortError();
            continue;
          }
          throw error;
        }
      }
    } catch (error) {
      aborted = isAbortError(error);
      throw error;
    } finally {
      if (joined) {
        this.buildingCalls -= 1;
        if (this.buildingCalls === 0) {
          // An aborted read is usually replaced at once; give its successor a moment to join before clearing.
          if (aborted) setTimeout(() => this.buildingCalls === 0 && this.setBuilding(null), BUILDING_GRACE_MS);
          else this.setBuilding(null);
        }
      }
    }
  }

  private takeCond({ cond, offset }: WindowResponse): void {
    const skipped = cond?.skipped ?? NO_SKIPS;
    if (JSON.stringify(skipped) !== JSON.stringify(this.skippedRules)) this.skippedRules = skipped;
    for (const [r, c, i] of (cond?.cells ?? []) as [number, number, number][]) {
      const style = cond?.styles[i];
      const row = offset + r;
      if (style === undefined || !this.cache.has(row)) continue;
      const cells = this.conds.get(row) ?? new Map<number, CondStyle>();
      cells.set(c, style);
      this.conds.set(row, cells);
    }
  }

  private applyWindow(window: WindowResponse, limit?: number): void {
    if (this.life.signal.aborted) return;
    for (let index = 0; index < window.rows.length; index += 1) {
      const row = window.offset + index;
      if (this.total !== null && row >= this.total) break;
      this.cache.set(row, window.rows[index] as Cell[]);
      this.conds.delete(row);
    }
    this.takeCond(window);
    if (typeof window.total === "number") this.total = window.total;
    const to = window.offset + window.rows.length;
    // An empty window past the rows read so far only says the table ends somewhere before it, not where.
    const ends = window.rows.length > 0 || window.offset <= this.loadedEnd;
    if (window.rows.length > 0) this.loadedEnd = Math.max(this.loadedEnd, to);
    // First-screen windows carry `total: null`; one that ends short of its `limit` has reached the last row.
    if (this.total === null && ends && limit !== undefined && window.rows.length < limit) this.total = to;
    this.notifyTotal();
    if (to > window.offset) this.notify({ from: window.offset, to });
    this.evict();
  }

  private notify(rows: { from: number; to: number }): void {
    for (const listener of this.listeners) listener(rows);
  }

  private settle(request: PendingRequest, error?: unknown): void {
    if (request.settled) return;
    request.settled = true;
    if (error === undefined) request.resolve();
    else request.reject(error);
  }

  private async openTab(): Promise<OpenTabResponse> {
    // The generated fetcher, not a hook: the session is opened once and shared by every window (FE-DATA-2 exception).
    const response = await this.send(() => sheetsOpenTab(this.ws, this.workbookId, this.tab, { signal: this.life.signal }), this.life.signal);
    if (this.life.signal.aborted) throw abortError();
    if (response.status !== 200) throw new Error(`the open route answered ${response.status}`);
    const opened = response.data;
    this.sessionToken = opened.session ?? null;
    this.opens += 1;
    const header = opened.columns.map(headerOf);
    if (this.header.length > 0 && (this.header.length !== header.length || this.header.some((c, i) => c.id !== header[i]!.id || c.holds !== header[i]!.holds))) {
      // Rows are kept as lists in column order: under other columns their values would stand under the wrong header. Those of a
      // column masked since are not the reader's any more.
      this.cache.clear();
      this.conds.clear();
      this.columnsRev += 1;
    }
    this.header = header;
    this.dataAsOfValue = opened.data_as_of;
    this.onOpen?.(opened);
    this.startCount();
    return opened;
  }

  private async reopen(): Promise<void> {
    this.opening = null;
    await this.open();
  }

  private evict(): void {
    if (this.cache.size <= this.maxCachedRows) return;
    const iterator = this.cache.keys();
    while (this.cache.size > this.maxCachedRows) {
      const key = iterator.next();
      if (key.done === true) break;
      this.cache.delete(key.value);
      this.conds.delete(key.value);
    }
  }
}
