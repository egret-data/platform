import { useMemo } from "react";
import type { SheetTab, SheetViz, VizSource } from "@/api/generated/model";
import { sourceForbiddenObject } from "@/api/sheets";
import { sheetErrorText } from "../../sheetErrors";
import type { ChartEditorFields } from "../../viz/ChartEditor";
import { resolveChartSource } from "../../viz/chartSource";
import { useSourceSession } from "../../viz/linking";
import type { RunQueue } from "../../viz/runQueue";
import { useSheetViz } from "../../viz/useSheetViz";
import { DEFAULT_CHART_TYPE, chartEditorFields, emptyVizParams, rangeColumns } from "../../viz/vizTabs";

export interface ChartFields {
  /** What the source is called; "" for one that is gone. */
  name: string;
  /** Null until the source has said what it has. */
  fields: ChartEditorFields | null;
  /** Why it cannot say. */
  problem: string | null;
  forbidden: string | null;
  retry: () => void;
}

/** One row is enough to learn the columns of a range: its answer names them all as long as no field is asked for. */
function headersOf(source: VizSource): SheetViz {
  const params = structuredClone(emptyVizParams(DEFAULT_CHART_TYPE)) as { spec: Record<string, unknown> };
  params.spec.row_limit = 1;
  return { source, viz_type: DEFAULT_CHART_TYPE, params: params as unknown as SheetViz["params"], filters: [] };
}

/** The fields a chart can use of `source`, for its editor: of a table, of a range (its first row), or of a pivot what the pivot shows. */
export function useChartFields({ workbookId, chartId, source, tabs, queue, savedRev }: { workbookId: string; chartId: string; source: VizSource | null; tabs: readonly SheetTab[]; queue: RunQueue | null; savedRev: number | null }): ChartFields {
  const resolved = useMemo(() => (source === null ? null : resolveChartSource(source, tabs)), [source, tabs]);
  const open = useSourceSession(workbookId, resolved?.ok === true ? resolved.openKey : null);
  const isRange = resolved?.ok === true && resolved.kind === "range";
  const draft = useMemo(() => (source === null || !isRange ? null : headersOf(source)), [source, isRange]);
  const forbidden = open.error === undefined ? null : sourceForbiddenObject(open.error);
  // In the queue under a name of its own: the queue holds one run per name, and this one is not the drawing. Never one more than the queue allows.
  const headers = useSheetViz({ workbookId, tabKey: chartId, session: open.data === undefined ? null : (open.data.session ?? ""), draft, enabled: isRange && queue !== null, savedRev, noun: "chart", refused: forbidden !== null, queue: queue ?? undefined, queueKey: `${chartId}:headers`, priority: "editor" });
  const fields = useMemo(() => {
    if (resolved?.ok !== true || open.data === undefined) return null;
    if (resolved.kind === "range") return headers.data === undefined || headers.error !== undefined ? null : chartEditorFields({ kind: "range", columns: rangeColumns(headers.data.columns), sourceTab: resolved.sourceTab });
    const columns = open.data.columns ?? [];
    return resolved.kind === "pivot" ? chartEditorFields({ kind: "pivot", columns, sourceTab: resolved.sourceTab, pivotTab: resolved.pivotTab! }) : chartEditorFields({ kind: "tab", columns, sourceTab: resolved.sourceTab });
  }, [resolved, open.data, headers.data, headers.error]);
  const { error: unread } = headers;
  let problem: string | null = null;
  if (resolved !== null && !resolved.ok) problem = resolved.message;
  else if (forbidden === null && open.error !== undefined) problem = sheetErrorText(open.error, "The source could not be opened. Try again.");
  else if (isRange && unread !== undefined) problem = unread.message;
  return { name: resolved?.ok === true ? resolved.sourceName : "", fields, problem, forbidden, retry: () => void open.refresh() };
}
