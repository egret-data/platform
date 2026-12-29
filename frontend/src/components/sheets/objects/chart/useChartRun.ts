import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useParams } from "react-router-dom";
import type { OpenTabResponse, SheetColumnMeta, SheetTab, VizRunResponse } from "@/api/generated/model";
import { sourceForbiddenObject } from "@/api/sheets";
import { sheetErrorText } from "../../sheetErrors";
import { CELLS_GONE, resolveChartSource } from "../../viz/chartSource";
import type { ChartViewStatus } from "../../viz/ChartView";
import { sourceSessionKey, useSourceSession } from "../../viz/linking";
import type { RunQueue } from "../../viz/runQueue";
import { useSheetViz } from "../../viz/useSheetViz";
import { chartEditorFields, hasNoFields, isSheetChartType, missingFieldText, rangeColumns } from "../../viz/vizTabs";
import { inRowOrder } from "../../viz/rangeChart";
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
  columns: ReturnType<typeof chartEditorFields>["columns"];
  /** The fields the source does not have any more, by column id. */
  missing: readonly string[];
  /** It names no field yet, so nothing is run. */
  blank: boolean;
  retry: () => void;
  cancel: () => void;
}

const NONE: readonly string[] = [];

/**
 * Runs one chart of a sheet as its viewer, through the workbook's queue: on screen first, then the ones just off it. It reads the
 * session its source shares with every other chart on it. The answer is kept for a minute after the chart is let go, so scrolling
 * back asks for nothing; when access is refused the rows go at once.
 */
export function useChartRun({ workbookId, chart, tabs, queue, visible, editing = false, savedRev }: { workbookId: string; chart: ChartObjectDoc; tabs: readonly SheetTab[]; queue: RunQueue | null; visible: boolean; /** Its editor is open: it goes before every other chart. */ editing?: boolean; savedRev: number | null }): ChartRun {
  const ws = useParams().workspace ?? "";
  const client = useQueryClient();
  const viz = useMemo(() => inRowOrder(chart.viz), [chart.viz]);
  const source = useMemo(() => resolveChartSource(viz.source, tabs), [viz.source, tabs]);
  const supported = isSheetChartType(viz.viz_type);
  const [settled, setSettled] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setSettled(true), NEAR_AFTER_MS);
    return () => window.clearTimeout(timer);
  }, []);
  const blank = source.ok && supported && hasNoFields(viz.params);
  const wanted = source.ok && supported && !blank && (visible || settled);
  const open = useSourceSession(workbookId, wanted ? source.openKey : null);
  // A session that could not be opened again is not one to read with.
  // A source that cannot be pinned to a moment (not Iceberg) has none: "" asks the server to read it as an open of it would.
  const session = open.error === undefined && open.data !== undefined ? (open.data.session ?? "") : null;
  const shut = open.error !== undefined && sourceForbiddenObject(open.error) !== null;
  const run = useSheetViz({ workbookId, tabKey: chart.id, refused: shut, session, draft: viz, enabled: wanted && queue !== null, savedRev, noun: "chart", queue: queue ?? undefined, priority: editing ? "editor" : visible ? "visible" : "near" });
  const { error: failure, data } = run;

  const refused = shut || failure?.code === "source_forbidden";

  // The session expired: its source is opened again, once until an answer comes. The other charts on it may have done so already.
  const expired = failure?.status === 410 ? session : null;
  const [renewed, setRenewed] = useState(false);
  const { refresh } = open;
  const openKey = source.ok ? source.openKey : "";
  useEffect(() => {
    if (expired === null || renewed) return;
    setRenewed(true);
    const now = client.getQueryState<OpenTabResponse>(sourceSessionKey(ws, workbookId, openKey));
    if (now?.fetchStatus !== "fetching" && now?.data?.session === expired) void refresh();
  }, [expired, renewed, refresh, client, ws, workbookId, openKey]);
  const answered = data !== undefined && failure === undefined && !run.running;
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
  else if ((!source.ok && source.gone) || failure?.code === "viz_source_missing") status = { kind: "source_deleted", message: !source.ok && source.message === CELLS_GONE ? CELLS_GONE : undefined };
  else if (!source.ok) status = { kind: "error", message: source.message };
  else if (!supported) status = { kind: "error", message: TYPE_TEXT };
  else if (open.error !== undefined) status = { kind: "error", message: sheetErrorText(open.error, "The source could not be opened. Try again.") };
  else if (failure?.code === "too_many_runs") status = { kind: "busy" };
  else if (failure?.code === "viz_field_missing" && failure.fields.length > 0) status = { kind: "error", message: missingFieldText(failure.fields, open.data?.columns ?? [], source.sourceName) };
  else if (failure !== undefined && (expired === null || (renewed && !run.running))) status = { kind: "error", message: failure.message };
  else if (run.waiting) status = { kind: "waiting" };
  else if (stopped === asked && !run.running && data === undefined) status = { kind: "error", message: STOPPED_TEXT };
  // Also while the source opens, or a place in the queue is waited for: "no data" would be a guess.
  const running = !blank && (run.running || (status.kind === "ok" && data === undefined));
  const missing = failure?.code === "viz_field_missing" ? failure.fields : NONE;
  return { status, answer: data, running, metrics: fields.metrics, columns: fields.columns, missing, blank, retry, cancel };
}
