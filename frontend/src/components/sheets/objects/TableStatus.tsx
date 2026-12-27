import { useMemo, useSyncExternalStore } from "react";
import { selectionFromGrid } from "../chrome/selection";
import { StatusBar } from "../chrome/StatusBar";
import type { ServerWindowSource } from "../grid/source/ServerWindowSource";
import { useLiveTable, type LiveTables } from "./liveTables";

const NOT_READ = () => Promise.reject(new DOMException("The table is not open.", "AbortError"));
const NO_CHANGE = () => () => undefined;

function useCount(source: ServerWindowSource | null): { rows: number | null; unavailable: boolean } {
  const subscribe = useMemo(() => (source === null ? NO_CHANGE : (notify: () => void) => source.subscribeTotal(notify)), [source]);
  const rows = useSyncExternalStore(subscribe, () => source?.rowCount() ?? null);
  const unavailable = useSyncExternalStore(subscribe, () => source?.countState() === "unavailable");
  return { rows, unavailable };
}

/** The status bar while a table on the sheet is selected: what it says of a data tab, read from that table. The figures are the engine's, over every row selected. */
export function TableStatus({ live, id, onGoToRow }: { live: LiveTables; id: string; onGoToRow: () => void }) {
  const table = useLiveTable(live, id);
  const source = table?.source ?? null;
  const picked = table?.selection ?? null;
  const columns = table?.columns;
  const { rows, unavailable } = useCount(source);
  const selection = useMemo(() => (source === null || picked === null ? null : selectionFromGrid(picked, (columns ?? []).map(c => c.id))), [columns, picked, source]);
  // One function per session: the bar drops an answer of the session, or of the selection, before.
  const summarize = useMemo(() => (source === null ? NOT_READ : source.summary.bind(source)), [source]);
  return <StatusBar selection={selection} rowCount={rows} countUnavailable={unavailable} summarize={summarize} onGoToRow={onGoToRow} asOf={table?.asOf ?? null} />;
}
