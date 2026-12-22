import type { Cell, CellSource } from "./CellSource.js";

export const TOTAL_ROWS = 100_000_000;
export const MIN_LATENCY_MS = 50;
export const MAX_LATENCY_MS = 300;
export const WINDOW_ROWS = 200;

export type ColumnType = "n" | "d" | "ts" | "s";

export type Column = { id: string; title: string; width: number; type: ColumnType };

export const COLUMNS: readonly Column[] = [
  { id: "l_orderkey", title: "l_orderkey", width: 100, type: "n" },
  { id: "l_linenumber", title: "l_linenumber", width: 90, type: "n" },
  { id: "l_partkey", title: "l_partkey", width: 90, type: "n" },
  { id: "l_suppkey", title: "l_suppkey", width: 90, type: "n" },
  { id: "l_quantity", title: "l_quantity", width: 80, type: "n" },
  { id: "l_extendedprice", title: "l_extendedprice", width: 100, type: "n" },
  { id: "l_discount", title: "l_discount", width: 80, type: "n" },
  { id: "l_shipdate", title: "l_shipdate", width: 100, type: "d" },
  { id: "l_returnflag", title: "l_returnflag", width: 100, type: "s" },
  { id: "l_linestatus", title: "l_linestatus", width: 100, type: "s" },
  { id: "l_created_at", title: "l_created_at", width: 160, type: "ts" },
  { id: "l_comment", title: "l_comment", width: 100, type: "s" },
];

const RETURN_FLAGS = ["N", "A", "R"] as const;
const LINE_STATUS = ["O", "F"] as const;
const SHIP_DATE_EPOCH_MS = Date.UTC(1995, 2, 14);
const CREATED_EPOCH_MS = Date.UTC(2024, 0, 1);
const DAY_MS = 86_400_000;

function shipDate(row: number): string {
  return new Date(SHIP_DATE_EPOCH_MS + (row % 1460) * DAY_MS).toISOString().slice(0, 10);
}

function createdAt(row: number): string {
  return new Date(CREATED_EPOCH_MS + (row % 86_400) * 1000).toISOString().slice(0, 19);
}

export function fakeCell(row: number, col: number): Cell {
  switch (col) {
    case 0:
      return { t: "n", v: String(row + 1) };
    case 1:
      return { t: "n", v: String((row % 7) + 1) };
    case 2:
      return { t: "n", v: String(((row * 97) % 200_000) + 1) };
    case 3:
      return { t: "n", v: String(((row * 31) % 10_000) + 1) };
    case 4:
      return { t: "n", v: String((row % 50) + 1) };
    case 5:
      return { t: "n", v: `${100 + (row % 900)}.${String((row * 7) % 100).padStart(2, "0")}` };
    case 6:
      return { t: "n", v: `0.${String((row * 3) % 100).padStart(2, "0")}` };
    case 7:
      return { t: "d", v: shipDate(row) };
    case 8:
      return { t: "s", v: RETURN_FLAGS[row % RETURN_FLAGS.length] };
    case 9:
      return { t: "s", v: LINE_STATUS[Math.floor(row / 3) % LINE_STATUS.length] };
    case 10:
      return { t: "ts", v: createdAt(row) };
    case 11:
      return { t: "s", v: `comment ${row}` };
    default:
      return { t: "null" };
  }
}

export interface FakeWindowSourceOptions {
  totalRows?: number;
  columns?: readonly Column[];
  minLatencyMs?: number;
  maxLatencyMs?: number;
  random?: () => number;
  maxCachedRows?: number;
}

type Listener = (rows: { from: number; to: number }) => void;

interface PendingRequest {
  from: number;
  to: number;
  signal?: AbortSignal;
  resolve: () => void;
  reject: (reason: unknown) => void;
  onAbort?: () => void;
}

function abortError(): Error {
  return new DOMException("The operation was aborted.", "AbortError");
}

export class FakeWindowSource implements CellSource {
  readonly columns: readonly Column[];
  private readonly totalRows: number;
  private readonly minLatencyMs: number;
  private readonly maxLatencyMs: number;
  private readonly random: () => number;
  private readonly maxCachedRows: number;
  private readonly cache = new Map<number, Cell[]>();
  private readonly listeners = new Set<Listener>();
  private queue: PendingRequest[] = [];
  private timer: ReturnType<typeof setTimeout> | null = null;
  private scheduledAt: number | null = null;
  // Observed latency samples count timer batches, not individual requests.
  private observedLatencySamples = 0;
  private observedLatencyMin = Infinity;
  private observedLatencyMax = 0;

  constructor(options: FakeWindowSourceOptions = {}) {
    this.totalRows = Math.max(0, Math.floor(options.totalRows ?? TOTAL_ROWS));
    this.columns = options.columns ?? COLUMNS;
    this.minLatencyMs = options.minLatencyMs ?? MIN_LATENCY_MS;
    this.maxLatencyMs = Math.max(this.minLatencyMs, options.maxLatencyMs ?? MAX_LATENCY_MS);
    this.random = options.random ?? Math.random;
    this.maxCachedRows = options.maxCachedRows ?? 20_000;
  }

  rowCount(): number | null {
    return this.totalRows;
  }

  peek(row: number, col: number): Cell | undefined {
    if (!Number.isInteger(row) || !Number.isInteger(col)) return undefined;
    if (row < 0 || row >= this.totalRows || col < 0 || col >= this.columns.length) return undefined;
    return this.cache.get(row)?.[col];
  }

  latencyStats(): {
    minLatencyMs: number;
    maxLatencyMs: number;
    samples: number;
    observedMinMs: number | null;
    observedMaxMs: number | null;
  } {
    return {
      minLatencyMs: this.minLatencyMs,
      maxLatencyMs: this.maxLatencyMs,
      samples: this.observedLatencySamples,
      observedMinMs: this.observedLatencySamples > 0 ? this.observedLatencyMin : null,
      observedMaxMs: this.observedLatencySamples > 0 ? this.observedLatencyMax : null,
    };
  }

  ensure(offset: number, limit: number, signal?: AbortSignal): Promise<void> {
    if (signal?.aborted === true) return Promise.reject(abortError());
    const rawFrom = Math.floor(offset);
    const rawTo = rawFrom + Math.max(0, Math.floor(limit));
    const from = Math.max(0, rawFrom);
    const to = Math.min(this.totalRows, rawTo);
    if (from >= to) return Promise.resolve();

    return new Promise<void>((resolve, reject) => {
      const request: PendingRequest = { from, to, signal, resolve, reject };
      if (signal !== undefined) {
        request.onAbort = () => {
          this.removeRequest(request);
          reject(abortError());
        };
        signal.addEventListener("abort", request.onAbort, { once: true });
      }
      this.queue.push(request);
      if (this.timer === null) {
        const delay = this.minLatencyMs + this.random() * (this.maxLatencyMs - this.minLatencyMs);
        this.scheduledAt = performance.now();
        this.timer = setTimeout(() => this.flush(), delay);
      }
    });
  }

  subscribe(onChange: Listener): () => void {
    this.listeners.add(onChange);
    return () => {
      this.listeners.delete(onChange);
    };
  }

  private removeRequest(request: PendingRequest): void {
    const index = this.queue.indexOf(request);
    if (index >= 0) this.queue.splice(index, 1);
    if (request.onAbort !== undefined) {
      request.signal?.removeEventListener("abort", request.onAbort);
      request.onAbort = undefined;
    }
    if (this.queue.length === 0 && this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
      this.scheduledAt = null;
    }
  }

  private flush(): void {
    const scheduledAt = this.scheduledAt;
    this.scheduledAt = null;
    this.timer = null;
    const batch = this.queue;
    this.queue = [];
    if (batch.length === 0) return;
    if (scheduledAt !== null) {
      const elapsed = performance.now() - scheduledAt;
      this.observedLatencySamples += 1;
      this.observedLatencyMin = Math.min(this.observedLatencyMin, elapsed);
      this.observedLatencyMax = Math.max(this.observedLatencyMax, elapsed);
    }

    const intervals: { from: number; to: number }[] = [];
    for (const request of batch) {
      if (request.onAbort !== undefined) {
        request.signal?.removeEventListener("abort", request.onAbort);
        request.onAbort = undefined;
      }
      intervals.push({ from: request.from, to: request.to });
    }
    intervals.sort((a, b) => a.from - b.from || a.to - b.to);
    const merged: { from: number; to: number }[] = [];
    for (const interval of intervals) {
      const last = merged[merged.length - 1];
      if (last !== undefined && interval.from <= last.to) {
        last.to = Math.max(last.to, interval.to);
      } else {
        merged.push({ ...interval });
      }
    }

    for (const interval of merged) {
      for (let row = interval.from; row < interval.to; row++) {
        if (!this.cache.has(row)) {
          const cells: Cell[] = new Array<Cell>(this.columns.length);
          for (let col = 0; col < this.columns.length; col++) {
            cells[col] = fakeCell(row, col);
          }
          this.cache.set(row, cells);
        }
      }
      this.notify(interval);
    }
    this.evict();

    for (const request of batch) request.resolve();
  }

  private notify(rows: { from: number; to: number }): void {
    for (const listener of this.listeners) listener(rows);
  }

  private evict(): void {
    if (this.cache.size <= this.maxCachedRows) return;
    const iterator = this.cache.keys();
    while (this.cache.size > this.maxCachedRows) {
      const key = iterator.next();
      if (key.done === true) break;
      this.cache.delete(key.value);
    }
  }
}
