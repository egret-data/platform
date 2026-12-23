export type Cell =
  | { t: "n"; v: string } | { t: "s"; v: string } | { t: "b"; v: boolean }
  | { t: "d"; v: string } | { t: "ts"; v: string } | { t: "null" } | { t: "e"; v: string; m?: string | null };

export interface CellSource {
  readonly columns: readonly { id: string; title: string; width: number }[];
  /** null while the total is still being counted. */
  rowCount(): number | null;
  /** Cached cell or undefined; never blocks. */
  peek(row: number, col: number): Cell | undefined;
  /** Load rows [offset, offset+limit). Resolves when cached. Aborts on signal. */
  ensure(offset: number, limit: number, signal?: AbortSignal): Promise<void>;
  subscribe(onChange: (rows: { from: number; to: number }) => void): () => void;
}
