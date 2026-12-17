import { TriangleAlert } from "lucide-react";

/**
 * KI-048. A box plot's quartiles are worked out in the browser from the raw rows the query
 * returns, and the query stops at the chart's Row limit. When the result is exactly that long the
 * database may well have had more, and the boxes then summarise only the first rows it handed
 * back. Nothing on the chart said so.
 *
 * `rows >= limit` rather than `>`: the query asks for no more than `limit` rows, so a full result
 * is the only sign that it was cut. A table of exactly `limit` rows gets the notice too, hence
 * "may" in the wording — the alternative is staying silent in the case that matters.
 *
 * Returns null when there is nothing to say, including a missing or non-positive limit.
 */
export function boxplotRowLimitNotice(rowCount: number, rowLimit: number | undefined | null): string | null {
  if (!rowLimit || rowLimit < 1 || rowCount < rowLimit) return null;
  const n = rowCount.toLocaleString("en-US");
  return `This box plot is worked out from the first ${n} rows only. The query stopped at its Row limit, so there may be more data that is not in the boxes. Raise the Row limit or filter the data down to see every row.`;
}

export function BoxplotRowLimitNotice({ rowCount, rowLimit }: { rowCount: number; rowLimit: number | undefined | null }) {
  const message = boxplotRowLimitNotice(rowCount, rowLimit);
  return message ? <Notice message={message} attr="data-boxplot-row-limit-notice" /> : null;
}

/**
 * Server-aggregated box plots keep every box summary row first and cap outliers to what the Row
 * limit leaves over; the server returns how many outliers that dropped. An empty summary means
 * nothing was hidden.
 */
export function boxplotOutliersNotShownNotice(dropped: number | null | undefined): string | null {
  if (dropped == null || !Number.isFinite(dropped) || dropped <= 0) return null;
  const n = Math.trunc(dropped).toLocaleString("en-US");
  const noun = Math.trunc(dropped) === 1 ? "outlier" : "outliers";
  return `${n} ${noun} not shown. The Row limit is filled by the box rows first, so some outliers were left out. Raise the Row limit or filter the data down to see them.`;
}

export function BoxplotOutliersNotShownNotice({ dropped }: { dropped: number | null | undefined }) {
  const message = boxplotOutliersNotShownNotice(dropped);
  return message ? <Notice message={message} attr="data-boxplot-outliers-not-shown-notice" /> : null;
}

function Notice({ message, attr }: { message: string; attr: string }) {
  return (
    <div
      role="status"
      {...{ [attr]: true }}
      className="flex shrink-0 items-start gap-2 rounded-md border border-highlight/50 bg-highlight/10 px-3 py-2 text-xs text-foreground"
    >
      <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-highlight" aria-hidden />
      <p className="min-w-0">{message}</p>
    </div>
  );
}
