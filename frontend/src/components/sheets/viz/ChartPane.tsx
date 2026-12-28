import { VizResultHeader } from "./VizResultHeader";
import { useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useQueryClient } from "@tanstack/react-query";
import { useParams } from "react-router-dom";
import { AlertTriangle } from "lucide-react";

import type { SheetColumnMeta, SheetTab, SheetViz, VizSource } from "@/api/generated/model";
import { sourceForbiddenObject } from "@/api/sheets";
import { SourceForbidden } from "@/components/sheets/SourceForbidden";
import { Button } from "@/components/ui/button";
import { ChartEditor } from "./ChartEditor";
import { ChartView, type ChartViewStatus } from "./ChartView";
import { useSourceSession } from "./linking";
import { SaveToDashboard } from "./SaveToDashboard";
import { useSheetViz } from "./useSheetViz";
import { chartEditorFields, isSheetChartType, missingFieldText, rangeColumns, removeFieldsFromParams, vizSourceOf } from "./vizTabs";

interface Props {
  workbookId: string;
  /** The chart tab; its `viz` is drawn as it is now, saved or not. */
  tab: SheetTab;
  /** Every tab of the workbook, to resolve the source and fill the source picker. */
  tabs: readonly SheetTab[];
  writable: boolean;
  /** A new viz for this tab (the caller writes it into the doc, which autosaves). */
  onChange: (viz: SheetViz) => void;
  /** The saved document holds this tab (the server runs a viz from there); `false` holds the run. Default true. */
  persisted?: boolean;
  /** Changes with each save: a "tab not found" answer that came before it is run again once. */
  savedRev?: number | null;
  /** The side panel's body, where the editor is drawn (`null`: closed). Omitted: inline. */
  editorHost?: HTMLElement | null;
  /** Reopens the editor in the side panel; given only while it is closed. */
  onOpenEditor?: () => void;
}

/** What the chart reads, resolved against the workbook's tabs, or why it cannot read anything. */
type Resolved =
  | { ok: true; kind: "tab" | "pivot" | "range"; openKey: string; sourceTab: SheetTab; pivotTab?: SheetTab; sourceName: string }
  | { ok: false; message: string };

const GONE: Record<"tab" | "pivot" | "range", string> = {
  tab: "The data tab this chart uses was deleted. Pick another source.",
  pivot: "The pivot this chart uses was deleted. Pick another source.",
  range: "The sheet this chart uses was deleted. Pick another source.",
};
/** The server's sentence for the same (`viz/mod.rs`, `CellsGone`). */
const CELLS_GONE = "The cells this chart uses were deleted. Pick another source.";

function resolveSource(source: VizSource | undefined, tabs: readonly SheetTab[]): Resolved {
  if (source === undefined) return { ok: false, message: "Pick a source for this chart." };
  const { kind, key } = vizSourceOf(source);
  const found = tabs.find(t => t.key === key);
  const foundKind = found === undefined ? undefined : (found.kind ?? "data");
  if (kind === "tab") {
    return found !== undefined && foundKind === "data"
      ? { ok: true, kind, openKey: key, sourceTab: found, sourceName: found.name }
      : { ok: false, message: GONE.tab };
  }
  if (kind === "range") {
    if ("range" in source && source.range.gone === true) return { ok: false, message: CELLS_GONE };
    return found !== undefined && foundKind === "sheet"
      ? { ok: true, kind, openKey: key, sourceTab: found, sourceName: found.name }
      : { ok: false, message: GONE.range };
  }
  if (found === undefined || foundKind !== "pivot") return { ok: false, message: GONE.pivot };
  // A chart on a pivot reads the pivot's own data tab; the pivot only narrows the fields.
  const pivotSource = found.viz?.source;
  const data = pivotSource !== undefined && "tab" in pivotSource ? tabs.find(t => t.key === pivotSource.tab) : undefined;
  if (data === undefined || (data.kind ?? "data") !== "data") {
    return { ok: false, message: `The data tab behind ${found.name} was deleted. Pick another source.` };
  }
  return { ok: true, kind, openKey: data.key, sourceTab: data, pivotTab: found, sourceName: found.name };
}

/**
 * A chart tab (spec §6): the source picker, Explore's chart type gallery and editor on the left, and Explore's preview
 * drawing the server's `viz/run` result. It opens the tab the chart reads (a data tab, a pivot's data tab or a sheet),
 * so the run uses that tab's session (S3-7), and posts the chart as a draft, so an unsaved edit draws at once.
 */
export function ChartPane({ workbookId, tab, tabs, writable, onChange, persisted = true, savedRev = null, editorHost, onOpenEditor }: Props) {
  const ws = useParams().workspace ?? "";
  const queryClient = useQueryClient();
  const viz = tab.viz ?? undefined;
  const resolved = useMemo(() => resolveSource(viz?.source, tabs), [viz?.source, tabs]);
  const vizType = viz?.viz_type ?? "";
  const supported = isSheetChartType(vizType);

  // The data tab's session is shared with its pivots, charts and grid (`linking.ts`).
  const open = useSourceSession(workbookId, resolved.ok ? resolved.openKey : null);
  const forbidden = open.error ? sourceForbiddenObject(open.error) : null;

  const run = useSheetViz({
    workbookId,
    tabKey: tab.key,
    session: open.data?.session ?? null,
    draft: viz ?? null,
    enabled: resolved.ok && supported && viz !== undefined,
    persisted,
    savedRev,
    refused: forbidden !== null,
    noun: "chart",
  });

  // A range has no columns until a run returns its headers; the first answer for a range is remembered, so a later
  // run (whose columns are aggregates) does not replace them (spec §6.4).
  const rangeKey = viz?.source !== undefined && "range" in viz.source ? JSON.stringify(viz.source.range) : null;
  const [headers, setHeaders] = useState<{ key: string; columns: SheetColumnMeta[] } | null>(null);
  if (rangeKey !== null && run.data !== undefined && headers?.key !== rangeKey) {
    setHeaders({ key: rangeKey, columns: rangeColumns(run.data.columns) });
  }

  const sourceColumns = useMemo<readonly SheetColumnMeta[]>(() => {
    if (!resolved.ok) return [];
    if (resolved.kind === "range") return headers?.key === rangeKey ? headers.columns : [];
    return open.data?.columns ?? [];
  }, [resolved, headers, rangeKey, open.data]);
  // The editor waits for the source's columns, so it never offers an empty list that then fills in.
  const fieldsReady = resolved.ok && open.data !== undefined && (resolved.kind !== "range" || headers?.key === rangeKey);
  const fields = useMemo(() => {
    if (!resolved.ok) return { columns: [], metrics: [] };
    return resolved.kind === "pivot"
      ? chartEditorFields({ kind: "pivot", columns: sourceColumns, sourceTab: resolved.sourceTab, pivotTab: resolved.pivotTab! })
      : chartEditorFields({ kind: resolved.kind, columns: sourceColumns, sourceTab: resolved.sourceTab });
  }, [resolved, sourceColumns]);

  const write = (next: Partial<SheetViz>) => {
    if (viz === undefined) return;
    onChange({ ...viz, ...next });
  };

  const problem = run.error;
  const missing = problem?.code === "viz_field_missing" && problem.fields.length > 0 && resolved.ok ? problem : undefined;
  const result = run.data;
  const error = missing !== undefined ? null : (problem?.message ?? (open.error && forbidden === null ? "The source could not be opened. Try again." : null));
  const status: ChartViewStatus = run.waiting ? { kind: "waiting" } : error !== null ? { kind: "error", message: error } : { kind: "ok" };

  let blocker: string | null = null;
  if (!resolved.ok) blocker = resolved.message;
  else if (!supported) blocker = "This chart type is not available in Sheets. Pick another chart type.";

  const editor = writable && (
    <ChartEditor viz={viz} tabs={tabs} fields={fieldsReady ? fields : null} answer={result} canWrite={writable} onChange={onChange} />
  );

  return (
    <div data-testid="chart-pane" className="flex min-h-0 flex-1 flex-col gap-3 overflow-auto p-3 min-[769px]:flex-row">
      {editorHost === undefined && writable && (
        <aside className="flex w-full shrink-0 flex-col gap-3 min-[769px]:w-72 min-[769px]:overflow-y-auto" aria-label="Chart editor">{editor}</aside>
      )}
      {editorHost != null && editor !== false && createPortal(<div className="flex flex-col gap-3 p-3" data-name="chart-editor">{editor}</div>, editorHost)}
      <section className="flex min-h-[24rem] min-w-0 flex-1 flex-col gap-2 min-[769px]:min-h-0" aria-label={tab.name}>
        <VizResultHeader name={tab.name} label="chart" onOpenEditor={writable ? onOpenEditor : undefined}>
          {viz !== undefined && blocker === null && <SaveToDashboard workbookId={workbookId} tabKey={tab.key} tabName={tab.name} />}
        </VizResultHeader>
        {blocker !== null ? (
          <div role="alert" className="flex items-start gap-2 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-sm">
            <AlertTriangle aria-hidden className="mt-0.5 h-4 w-4 shrink-0 text-warning" />
            <p>{blocker}</p>
          </div>
        ) : forbidden !== null ? (
          <SourceForbidden ws={ws} object={forbidden} />
        ) : (
          <>
            {missing !== undefined && resolved.ok && (
              <div role="alert" className="flex items-center gap-2 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-sm">
                <AlertTriangle aria-hidden className="h-4 w-4 shrink-0 text-warning" />
                <p className="flex-1">{missingFieldText(missing.fields, sourceColumns, resolved.sourceName)}</p>
                {writable && viz !== undefined && (
                  <Button size="sm" variant="outline" onClick={() => write({ params: removeFieldsFromParams(viz.params, missing.fields) })}>
                    Fix
                  </Button>
                )}
              </div>
            )}
            {result !== undefined && result.warnings.length > 0 && (
              <ul role="status" aria-label="Chart warnings" className="space-y-0.5 rounded-md border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
                {result.warnings.map((w, i) => <li key={`${w.code}:${w.field ?? ""}:${i}`}>{w.message}</li>)}
              </ul>
            )}
            <ChartView
              viz={viz}
              answer={result}
              status={status}
              running={run.running}
              metrics={fields.metrics}
              onRetry={() => {
                void open.refresh();
                void queryClient.invalidateQueries({ queryKey: ["sheetsRunViz", ws, workbookId, tab.key] });
              }}
              emptyHint={writable ? "Pick fields on the left to draw a chart." : "This chart has no fields yet."}
            />
          </>
        )}
      </section>
    </div>
  );
}
