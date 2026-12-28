export type Cell =
  | { t: "n"; v: string } | { t: "s"; v: string } | { t: "b"; v: boolean }
  | { t: "d"; v: string } | { t: "ts"; v: string } | { t: "null" } | { t: "e"; v: string; m?: string | null };

export interface CellSource {
  readonly columns: readonly { id: string; title: string; width: number; /** What its cells hold (type, masked): other rows are read when it changes. */ holds?: string }[];
  /** null while the total is still being counted. */
  rowCount(): number | null;
  /** Cached cell or undefined; never blocks. */
  peek(row: number, col: number): Cell | undefined;
  /** Load rows [offset, offset+limit). Resolves when cached. Aborts on signal. */
  ensure(offset: number, limit: number, signal?: AbortSignal): Promise<void>;
  /** Rows to size the grid by while `rowCount()` is null; a source that never counts lazily leaves it out. */
  rowEstimate?(): number;
  /** `pending` until the count route answers; `unavailable` when it failed or timed out. */
  countState?(): "pending" | "done" | "unavailable";
  /** Fires when the total or the estimate changes. */
  subscribeTotal?(onChange: () => void): () => void;
  subscribe(onChange: (rows: { from: number; to: number }) => void): () => void;
}
