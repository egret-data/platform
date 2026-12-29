import { useEffect, useMemo, useState } from "react";
import { BarChart3 } from "lucide-react";

import type { AnyChartParams, VizType } from "@/api/charts";
import type { SheetViz, VizRunResponse } from "@/api/generated/model";
import { ChartRenderer } from "@/components/chart/ChartRenderer";
import { PreviewPane } from "@/components/chart/PreviewPane";
import { Button } from "@/components/ui/button";
import { labelBlankDimensions } from "./blank";
import { withMetricTitles } from "./fields";
import { inRowOrder } from "./rangeChart";
import { WAITING_FOR_SAVE_TEXT } from "./useSheetViz";

/** Why the chart cannot draw its answer, if it cannot. Loading is the separate `running` flag. */
export type ChartViewStatus =
  | { kind: "ok" }
  | { kind: "waiting" }
  | { kind: "no_access" }
  | { kind: "source_deleted"; message?: string }
  | { kind: "busy" }
  | { kind: "error"; message: string };

/** The G5 sentences (plan "Sentences"). */
export const CHART_VIEW_TEXT = {
  loading: "Calculating…",
  noAccess: "You don't have access to the data behind this chart.",
  sourceDeleted: "The source of this chart was deleted. Pick another source.",
  noRows: "No data for this chart.",
  busy: "Too many charts are loading. Try again.",
} as const;

/** How long the loading sentence waits before it offers Cancel. */
export const CANCEL_AFTER_MS = 1000;

interface Props {
  viz: SheetViz | undefined;
  /** The last run's answer; kept on screen, dimmed, while the next run is on its way. */
  answer?: VizRunResponse;
  status: ChartViewStatus;
  running: boolean;
  /** The metrics the editor offers, so a result column gets its readable title. */
  metrics: Parameters<typeof withMetricTitles>[2];
  /**
   * A chart object's box on the sheet (120–4000 × 80–4000 px). Omitted: a chart tab, which fills its section and
   * draws its states exactly as Explore's preview does.
   */
  width?: number;
  height?: number;
  onRetry: () => void;
  /** Stops the run; offered on a chart object once loading takes longer than a second. */
  onCancel?: () => void;
  /** A chart tab's empty-state hint. */
  emptyHint?: string;
}

const NO_SETTINGS = {};
const noDrill = () => {};

/**
 * The chart and every state that stands in for it (G5 T4). It runs nothing: the owner runs the viz and hands over the
 * answer and the status, so resizing a chart object only redraws it.
 */
export function ChartView({ viz, answer, status, running, metrics, width, height, onRetry, onCancel, emptyHint = "" }: Props) {
  const params = useMemo(() => ((viz === undefined ? {} : inRowOrder(viz).params) ?? {}) as unknown as AnyChartParams, [viz]);
  const titledParams = useMemo(() => withMetricTitles(params, answer?.columns ?? [], metrics), [params, answer, metrics]);
  const rows = useMemo(
    () => labelBlankDimensions(params, answer?.columns ?? [], (answer?.rows ?? []) as unknown[][]),
    [params, answer],
  );
  const metricTypes = useMemo(() => Object.fromEntries((answer?.columns ?? []).map(c => [c.name, c.type])), [answer]);
  const vizType = (viz?.viz_type ?? "") as VizType;

  if (width === undefined || height === undefined) {
    return (
      <div
        data-testid="chart-preview"
        data-running={String(running)}
        className={`flex min-h-0 flex-1 flex-col transition-opacity ${running && answer !== undefined ? "opacity-60" : ""}`}
      >
        {status.kind === "waiting" ? (
          <p role="status" className="px-3 py-2 text-sm text-muted-foreground">{WAITING_FOR_SAVE_TEXT}</p>
        ) : (
          <PreviewPane
            viz={vizType}
            params={titledParams}
            columns={answer?.columns ?? []}
            rows={rows}
            metricTypes={metricTypes}
            columnSettings={NO_SETTINGS}
            conditionalFormatting={[]}
            isRunning={running && answer === undefined}
            error={tabError(status)}
            finished={answer !== undefined}
            onRetry={onRetry}
            onCellDrill={noDrill}
            emptyIcon={BarChart3}
            emptyTitle="No chart yet"
            emptyHint={emptyHint}
          />
        )}
      </div>
    );
  }

  return (
    <div
      data-testid="chart-view"
      data-running={String(running)}
      style={{ width, height }}
      className="relative flex min-h-0 min-w-0 flex-col overflow-hidden rounded-md border bg-background"
    >
      <ObjectBody
        status={status} running={running} answer={answer} rows={rows} vizType={vizType} params={titledParams}
        metricTypes={metricTypes} onRetry={onRetry} onCancel={onCancel}
      />
    </div>
  );
}

/**
 * What stands in for the drawing of a chart object, in words; null when it is drawn. The object says it to a screen reader once and only
 * for the chart the person is on: a sheet may hold thirty.
 */
export function chartSentence(status: ChartViewStatus, running: boolean, answer: VizRunResponse | undefined): string | null {
  if (status.kind === "waiting") return WAITING_FOR_SAVE_TEXT;
  const failed = tabError(status);
  if (failed !== null) return failed;
  if (running && answer === undefined) return CHART_VIEW_TEXT.loading;
  return answer === undefined || answer.rows.length === 0 ? CHART_VIEW_TEXT.noRows : null;
}

/** A chart tab's error line: a refusal the tab did not already explain, or the server's sentence. */
function tabError(status: ChartViewStatus): string | null {
  switch (status.kind) {
    case "error": return status.message;
    case "no_access": return CHART_VIEW_TEXT.noAccess;
    case "source_deleted": return status.message ?? CHART_VIEW_TEXT.sourceDeleted;
    case "busy": return CHART_VIEW_TEXT.busy;
    default: return null;
  }
}

interface BodyProps {
  status: ChartViewStatus;
  running: boolean;
  answer: VizRunResponse | undefined;
  rows: unknown[][];
  vizType: VizType;
  params: AnyChartParams;
  metricTypes: Record<string, string>;
  onRetry: () => void;
  onCancel?: () => void;
}

function ObjectBody({ status, running, answer, rows, vizType, params, metricTypes, onRetry, onCancel }: BodyProps) {
  // A refusal wins over everything, and drops the cached rows with it (G5: "cached rows go when access is refused").
  if (status.kind === "no_access") return <Sentence text={CHART_VIEW_TEXT.noAccess} />;
  if (status.kind === "source_deleted") return <Sentence text={status.message ?? CHART_VIEW_TEXT.sourceDeleted} />;
  if (status.kind === "waiting") return <Sentence text={WAITING_FOR_SAVE_TEXT} />;
  if (status.kind === "busy") return <Sentence text={CHART_VIEW_TEXT.busy} onRetry={onRetry} />;
  if (status.kind === "error") return <Sentence text={status.message} onRetry={onRetry} failed />;
  if (running && answer === undefined) return <Calculating onCancel={onCancel} />;
  if (answer === undefined || rows.length === 0) return <Sentence text={CHART_VIEW_TEXT.noRows} />;
  return (
    <div className={`min-h-0 min-w-0 flex-1 p-1 transition-opacity ${running ? "opacity-60" : ""}`}>
      <ChartRenderer vizType={vizType} params={params} columns={answer.columns} rows={rows} metricTypes={metricTypes} />
    </div>
  );
}

function Sentence({ text, onRetry, failed = false }: { text: string; onRetry?: () => void; failed?: boolean }) {
  return (
    <div
      className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 overflow-hidden p-2 text-center text-xs text-muted-foreground"
    >
      <p className={failed ? "text-destructive" : undefined}>{text}</p>
      {onRetry && <Button size="sm" variant="outline" onClick={onRetry}>Retry</Button>}
    </div>
  );
}

function Calculating({ onCancel }: { onCancel?: () => void }) {
  const [late, setLate] = useState(false);
  useEffect(() => {
    const id = setTimeout(() => setLate(true), CANCEL_AFTER_MS);
    return () => clearTimeout(id);
  }, []);
  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 overflow-hidden p-2 text-center text-xs text-muted-foreground">
      <p>{CHART_VIEW_TEXT.loading}</p>
      {late && onCancel && <Button size="sm" variant="outline" onClick={onCancel}>Cancel</Button>}
    </div>
  );
}
