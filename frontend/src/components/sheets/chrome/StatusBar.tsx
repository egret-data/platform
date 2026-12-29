import { Clock3, CornerDownRight } from "lucide-react";
import { useEffect, useMemo, useState } from "react";

import { ApiError } from "@/api/client";
import type { RowsRange, SummaryResponse } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { DecimalSum, formatDecimalCapped } from "../decimal";
import { isWindowUnavailable, sheetErrorText } from "@/components/sheets/sheetErrors";
import type { SelectionStats } from "../grid/sheet/SheetCellSource";
import { planSummary, type SheetSelection } from "./selection";

/** Waited after the selection settles before asking, so a drag does not send one request per row. */
export const SUMMARY_DEBOUNCE_MS = 150;

const pad = (n: number) => String(n).padStart(2, "0");

/** The same UTC clock the `timestamp` cells show, with the zone named. */
export function formatUtc(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())} UTC`;
}

export interface DataStatusProps {
  kind?: "data";
  selection: SheetSelection | null;
  rowCount: number | null;
  /** The count route failed or timed out: say so instead of counting forever. */
  countUnavailable?: boolean;
  summarize: (column: string, rows: RowsRange | "all", signal: AbortSignal) => Promise<SummaryResponse>;
  onGoToRow: () => void;
}

/** A sheet tab: the figures of the loaded cells in the selection. */
export interface SheetStatusProps {
  kind: "sheet";
  stats: SelectionStats | null;
  /** A short message (edited together: `Lan changed C4`, cells dropped). */
  notice?: string | null;
}

/** A pivot or chart tab: nothing on the left. */
export interface VizStatusProps {
  kind: "viz";
}

/** The "Data as of" stamp of the active data tab (or the one a pivot or chart reads), shown once at the right end. */
export type StatusBarProps = (DataStatusProps | SheetStatusProps | VizStatusProps) & { asOf?: string | null };

const figures = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });

type SummaryState =
  | { key: string; state: "loading" }
  | { key: string; state: "done"; summary: SummaryResponse }
  | { key: string; state: "error"; error: unknown };

/** `400 unsupported_engine`: count, summary and edge build Trino SQL only (B6). */
export function isUnsupportedEngine(error: unknown): boolean {
  return error instanceof ApiError && error.status === 400 && error.code === "unsupported_engine";
}

/** One id per `summarize` function: a new session (sort, reload, tab) brings a new one. */
const sourceIds = new WeakMap<object, number>();
let nextSourceId = 0;
function sourceId(summarize: object): number {
  let id = sourceIds.get(summarize);
  if (id === undefined) {
    nextSourceId += 1;
    id = nextSourceId;
    sourceIds.set(summarize, id);
  }
  return id;
}

function isAbort(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

function Figure({ label, value }: { label: string; value: string }) {
  return (
    <span className="whitespace-nowrap" title={`${label} ${value}`}>
      <span className="text-muted-foreground">{label}</span>
      <span className="ml-1 font-medium text-foreground tabular-nums">{value}</span>
    </span>
  );
}

/**
 * The strip under the grid: the row count, Go to row, and the selection's count, sum, average, min and
 * max read on the engine. Sum, average, min and max are decimal strings and are shown as sent.
 */
function DataStatus({ selection, rowCount, countUnavailable = false, summarize, onGoToRow }: DataStatusProps) {
  const plan = useMemo(() => planSummary(selection, rowCount), [selection, rowCount]);
  // The source is part of the key: the same column and rows on another session are another answer.
  // A Retry after a retryable 503 bumps the attempt, which makes the key new and asks again.
  const [attempt, setAttempt] = useState(0);
  const key = plan.kind === "request" ? JSON.stringify([sourceId(summarize), plan.column, plan.rows, attempt]) : null;
  const [result, setResult] = useState<SummaryState | null>(null);

  useEffect(() => {
    if (plan.kind !== "request" || key === null) return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      setResult({ key, state: "loading" });
      summarize(plan.column, plan.rows, controller.signal).then(
        summary => {
          if (!controller.signal.aborted) setResult({ key, state: "done", summary });
        },
        (error: unknown) => {
          if (!controller.signal.aborted && !isAbort(error)) setResult({ key, state: "error", error });
        },
      );
    }, SUMMARY_DEBOUNCE_MS);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
    // `key` names the plan; the plan object itself is rebuilt on every selection object.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, summarize]);

  const current = result !== null && result.key === key ? result : null;

  let body: React.ReactNode = null;
  if (plan.kind === "multi") body = <span className="text-muted-foreground">Select cells in one column to see a summary</span>;
  else if (plan.kind === "too_large") body = <span className="text-muted-foreground">Selection too large to summarise</span>;
  else if (plan.kind === "request") {
    if (current === null || current.state === "loading") body = <span className="text-muted-foreground">Summarising…</span>;
    else if (current.state === "error") {
      body = (
        <span className="inline-flex items-center gap-2 text-destructive">
          {isUnsupportedEngine(current.error)
            ? "Summaries are available for Trino sources only."
            : sheetErrorText(current.error, "Failed to summarise the selection.")}
          {isWindowUnavailable(current.error) && (
            <Button type="button" variant="outline" size="sm" className="h-6 px-2 text-xs" onClick={() => setAttempt(a => a + 1)}>
              Retry
            </Button>
          )}
        </span>
      );
    } else {
      const s = current.summary;
      body = (
        <>
          <Figure label="Count" value={s.count.toLocaleString("en-US")} />
          {s.sum != null && <Figure label="Sum" value={s.sum} />}
          {s.avg != null && <Figure label="Avg" value={s.avg} />}
          {s.min != null && <Figure label="Min" value={s.min} />}
          {s.max != null && <Figure label="Max" value={s.max} />}
        </>
      );
    }
  }

  return (
    <>
      <span className="whitespace-nowrap text-muted-foreground tabular-nums">
        {rowCount === null ? (countUnavailable ? "Row count unavailable" : "Counting rows…") : `${rowCount.toLocaleString("en-US")} rows`}
      </span>
      <Button
        type="button"
        variant="ghost"
        size="sm"
        aria-label="Go to row"
        aria-keyshortcuts="Control+G"
        className="h-6 gap-1 px-2 text-xs font-normal text-muted-foreground hover:text-foreground"
        onClick={onGoToRow}
      >
        <CornerDownRight aria-hidden className="h-3.5 w-3.5" /> Go to row
        <kbd aria-hidden className="ml-1 rounded border bg-background px-1 font-sans text-xs leading-4 text-muted-foreground">
          Ctrl+G
        </kbd>
      </Button>
      <div role="group" aria-live="polite" aria-label="Selection summary" className="ml-auto flex min-w-0 items-center gap-3 overflow-hidden">
        {body}
      </div>
    </>
  );
}

function SheetStatus({ stats }: SheetStatusProps) {
  let body: React.ReactNode = null;
  if (stats !== null && stats.count > 0) {
    const text = (n: number) => figures.format(n);
    // The sum arrives as an exact decimal string; the average is derived from it on `bigint`, rounded to two places.
    const total = new DecimalSum();
    total.add(stats.sum);
    if (!stats.complete) {
      body = (
        <>
          <span className="text-muted-foreground" title="Part of the selection is not loaded yet, so no sum is shown.">
            Count only
          </span>
          <Figure label="Count" value={text(stats.count)} />
        </>
      );
    } else {
      body = (
        <>
          {stats.numeric >= 2 && <Figure label="Sum" value={formatDecimalCapped(stats.sum)} />}
          {stats.numeric >= 2 && <Figure label="Avg" value={formatDecimalCapped(total.average(stats.numeric))} />}
          <Figure label="Count" value={text(stats.count)} />
        </>
      );
    }
  }
  return (
    <div role="group" aria-live="polite" aria-label="Selection summary" className="ml-auto flex min-w-0 items-center gap-3 overflow-hidden">
      {body}
    </div>
  );
}

/**
 * The strip at the right of the bottom bar, for every tab kind: a data tab's row count, Go to row and summary, a sheet
 * tab's Sum, Average and Count, nothing for a pivot or chart; and the "Data as of" stamp, once, at the right end.
 */
export function StatusBar(props: StatusBarProps) {
  const { asOf } = props;
  const notice = props.kind === "sheet" ? (props.notice ?? null) : null;
  return (
    <div data-name="sheet-status-bar" className="flex h-8 min-w-0 flex-1 items-center gap-3 px-3 text-xs">
      {notice !== null && <span data-name="coedit-status" role="status" className="truncate text-foreground">{notice}</span>}
      {props.kind === "sheet" ? <SheetStatus {...props} /> : props.kind === "viz" ? <span className="ml-auto" /> : <DataStatus {...props} />}
      {asOf != null && (
        <span data-name="data-as-of" className="inline-flex items-center gap-1 whitespace-nowrap text-muted-foreground tabular-nums" title={asOf}>
          <Clock3 aria-hidden className="h-3 w-3" />
          Data as of {formatUtc(asOf)}
        </span>
      )}
    </div>
  );
}
