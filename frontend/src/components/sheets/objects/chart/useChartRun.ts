import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useParams } from "react-router-dom";
import type { OpenTabResponse, SheetColumnMeta, SheetTab, VizRunResponse } from "@/api/generated/model";
import { sourceForbiddenObject } from "@/api/sheets";
import { sheetErrorText } from "../../sheetErrors";
import { resolveChartSource } from "../../viz/chartSource";
import type { ChartViewStatus } from "../../viz/ChartView";
import { sourceSessionKey, useSourceSession } from "../../viz/linking";
import type { RunQueue } from "../../viz/runQueue";
import { useSheetViz } from "../../viz/useSheetViz";
import { chartEditorFields, isSheetChartType, missingFieldText, rangeColumns } from "../../viz/vizTabs";
import type { ChartObjectDoc } from "./chartOps";

export const STOPPED_TEXT = "The calculation was stopped.";
/** A chart just off screen waits this long, so the ones on screen are asked for first and a quick scroll past asks for nothing. */
export const NEAR_AFTER_MS = 250;
export const TYPE_TEXT = "This chart type is not available in Sheets. Pick another chart type.";

export interface ChartRun {
  status: ChartViewStatus;
  /** The last answer. Refused, the status says so in its place (`ChartView`) and the rows are taken out of the browser. */
  answer: VizRunResponse | undefined;
  running: boolean;
  metrics: ReturnType<typeof chartEditorFields>["metrics"];
  retry: () => void;
  cancel: () => void;
}

/** Takes the rows of a chart out of the browser: its answers under every session and draft. */
export function forgetRows(client: QueryClient, ws: string, workbookId: string, chartId: string): void {
  for (const query of client.getQueryCache().findAll({ queryKey: ["sheetsRunViz", ws, workbookId, chartId] })) {
    if (query.getObserversCount() === 0) client.getQueryCache().remove(query);
    // The one on screen keeps its error: taken away it would be asked for again at once.
    else if (query.state.data !== undefined) query.setState({ ...query.state, data: undefined });
  }
}

/**
 * Runs one chart of a sheet as its viewer, through the workbook's queue: on screen first, then the ones just off it. It reads the
 * session its source shares with every other chart on it. The answer is kept for a minute after the chart is let go, so scrolling
 * back asks for nothing; when access is refused the rows go at once.
 */
export function useChartRun({ workbookId, chart, tabs, queue, visible, savedRev }: { workbookId: string; chart: ChartObjectDoc; tabs: readonly SheetTab[]; queue: RunQueue | null; visible: boolean; savedRev: number | null }): ChartRun {
  const ws = useParams().workspace ?? "";
  const client = useQueryClient();
  const { viz } = chart;
  const source = useMemo(() => resolveChartSource(viz.source, tabs), [viz.source, tabs]);
  const supported = isSheetChartType(viz.viz_type);
  const [settled, setSettled] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setSettled(true), NEAR_AFTER_MS);
    return () => window.clearTimeout(timer);
  }, []);
  const wanted = source.ok && supported && (visible || settled);
  const open = useSourceSession(workbookId, wanted ? source.openKey : null);
  // A session that could not be opened again is not one to read with.
  // A source that cannot be pinned to a moment (not Iceberg) has none: "" asks the server to read it as an open of it would.
  const session = open.error === undefined && open.data !== undefined ? (open.data.session ?? "") : null;
  const run = useSheetViz({ workbookId, tabKey: chart.id, session, draft: viz, enabled: wanted && queue !== null, savedRev, noun: "chart", queue: queue ?? undefined, priority: visible ? "visible" : "near" });
  const { error, data } = run;

  const refused = (open.error !== undefined && sourceForbiddenObject(open.error) !== null) || error?.code === "source_forbidden";
  useEffect(() => {
    if (refused) forgetRows(client, ws, workbookId, chart.id);
  }, [refused, client, ws, workbookId, chart.id]);

  // The session expired: its source is opened again, once until an answer comes. The other charts on it may have done so already.
  const expired = error?.status === 410 ? session : null;
  const [renewed, setRenewed] = useState(false);
  const { refresh } = open;
  const openKey = source.ok ? source.openKey : "";
  useEffect(() => {
    if (expired === null || renewed) return;
    setRenewed(true);
    const now = client.getQueryState<OpenTabResponse>(sourceSessionKey(ws, workbookId, openKey));
    if (now?.fetchStatus !== "fetching" && now?.data?.session === expired) void refresh();
  }, [expired, renewed, refresh, client, ws, workbookId, openKey]);
  const answered = data !== undefined && error === undefined && !run.running;
  if (renewed && answered) setRenewed(false);

  // Without a session a source that was opened again looks the same as before: its charts are told.
  const { openedAt } = open;
  const readFrom = useRef(openedAt);
  useEffect(() => {
    const before = readFrom.current;
    readFrom.current = openedAt;
    if (session === "" && before !== 0 && before !== openedAt) void client.invalidateQueries({ queryKey: ["sheetsRunViz", ws, workbookId, chart.id] });
  }, [openedAt, session, client, ws, workbookId, chart.id]);

  // Stopped by the person: said until the chart, its source or its look changes, or Retry.
  const asked = `${session}\n${JSON.stringify(viz)}`;
  const [stopped, setStopped] = useState<string | null>(null);
  const { cancel: cancelRun } = run;
  const cancel = useCallback(() => {
    setStopped(asked);
    cancelRun();
  }, [asked, cancelRun]);
  const retry = useCallback(() => {
    setStopped(null);
    if (open.error !== undefined) void refresh();
    else void client.invalidateQueries({ queryKey: ["sheetsRunViz", ws, workbookId, chart.id] });
  }, [open.error, refresh, client, ws, workbookId, chart.id]);

  const fields = useMemo(() => {
    if (!source.ok) return { columns: [], metrics: [] };
    const columns: readonly SheetColumnMeta[] = source.kind === "range" ? rangeColumns(data?.columns ?? []) : (open.data?.columns ?? []);
    return source.kind === "pivot" ? chartEditorFields({ kind: "pivot", columns, sourceTab: source.sourceTab, pivotTab: source.pivotTab! }) : chartEditorFields({ kind: source.kind, columns, sourceTab: source.sourceTab });
  }, [source, data, open.data]);

  let status: ChartViewStatus = { kind: "ok" };
  if (refused) status = { kind: "no_access" };
  else if ((!source.ok && source.gone) || error?.code === "viz_source_missing") status = { kind: "source_deleted" };
  else if (!source.ok) status = { kind: "error", message: source.message };
  else if (!supported) status = { kind: "error", message: TYPE_TEXT };
  else if (open.error !== undefined) status = { kind: "error", message: sheetErrorText(open.error, "The source could not be opened. Try again.") };
  else if (error?.code === "too_many_runs") status = { kind: "busy" };
  else if (error?.code === "viz_field_missing" && error.fields.length > 0) status = { kind: "error", message: missingFieldText(error.fields, open.data?.columns ?? [], source.sourceName) };
  else if (error !== undefined && (expired === null || (renewed && !run.running))) status = { kind: "error", message: error.message };
  else if (run.waiting) status = { kind: "waiting" };
  else if (stopped === asked && !run.running && data === undefined) status = { kind: "error", message: STOPPED_TEXT };
  // Also while the source opens, or a place in the queue is waited for: "no data" would be a guess.
  const running = run.running || (status.kind === "ok" && data === undefined);
  return { status, answer: data, running, metrics: fields.metrics, retry, cancel };
}
