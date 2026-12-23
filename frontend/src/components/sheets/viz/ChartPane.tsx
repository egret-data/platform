import { VizResultHeader } from "./VizResultHeader";
import { useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useQueryClient } from "@tanstack/react-query";
import { useParams } from "react-router-dom";
import { AlertTriangle, BarChart3 } from "lucide-react";

import type { AnyChartParams, ChartOrderBy, VizType } from "@/api/charts";
import type { SheetColumnMeta, SheetTab, SheetViz, VizSource } from "@/api/generated/model";
import { sourceForbiddenObject } from "@/api/sheets";
import { CHART_TYPES } from "@/components/chart/chartTypes";
import { ChartTypeGallery } from "@/components/chart/ChartTypeGallery";
import { PreviewPane } from "@/components/chart/PreviewPane";
import { StudioPanel } from "@/components/chart/StudioPanel";
import { getDescriptor } from "@/components/chart/viz/registry";
import { SourceForbidden } from "@/components/sheets/SourceForbidden";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useSourceSession } from "./linking";
import { labelBlankDimensions } from "./blank";
import { SaveToDashboard } from "./SaveToDashboard";
import { SourcePicker } from "./SourcePicker";
import { withMetricTitles } from "./fields";
import { WAITING_FOR_SAVE_TEXT, useSheetViz } from "./useSheetViz";
import {
  SHEET_CHART_TYPES, VIZ_ROW_LIMIT, chartEditorFields, emptyVizParams, isSheetChartType, missingFieldText, rangeColumns,
  removeFieldsFromParams, vizSourceOf,
} from "./vizTabs";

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

const NO_UNITS: Record<string, string> = {};
const NO_SETTINGS = {};
const noDrill = () => {};
const noUnitRow = () => null;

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
  const descriptor = supported ? getDescriptor(vizType) : undefined;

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

  const params = useMemo(() => (viz?.params ?? {}) as unknown as AnyChartParams, [viz?.params]);
  const config = useMemo(() => (descriptor ? descriptor.fromParams(params) : undefined), [descriptor, params]);

  const write = (next: Partial<SheetViz>) => {
    if (viz === undefined) return;
    onChange({ ...viz, ...next });
  };

  const onConfigChange = (patch: object) => {
    if (descriptor === undefined || config === undefined) return;
    const nextConfig = { ...(config as object), ...patch } as typeof config;
    const old = params as { spec?: { temporal_units?: Record<string, string>; orderby?: ChartOrderBy[] }; settings?: Record<string, unknown> };
    const spec = descriptor.buildSpec(nextConfig, {
      filters: [], rowLimit: VIZ_ROW_LIMIT, temporalUnits: old.spec?.temporal_units ?? {}, orderby: old.spec?.orderby ?? [],
    });
    write({
      params: { version: 2, spec: { ...spec, filters: [] }, settings: { ...(old.settings ?? {}), ...descriptor.toSettings(nextConfig) } },
    });
  };

  const onPickType = (next: VizType) => {
    if (viz === undefined || next === vizType) return;
    const same = descriptor !== undefined && getDescriptor(next)?.prefix === descriptor.prefix;
    write({ viz_type: next, params: same ? viz.params : emptyVizParams(next) });
  };

  const onPickSource = (source: VizSource) => {
    const type = supported ? (vizType as VizType) : SHEET_CHART_TYPES[0]!;
    onChange({ source, viz_type: type, params: emptyVizParams(type), filters: [] });
  };

  const problem = run.error;
  const missing = problem?.code === "viz_field_missing" && problem.fields.length > 0 && resolved.ok ? problem : undefined;
  const result = run.data;
  const titledParams = useMemo(() => withMetricTitles(params, result?.columns ?? [], fields.metrics), [params, result, fields.metrics]);
  const drawnRows = useMemo(
    () => labelBlankDimensions(params, result?.columns ?? [], (result?.rows ?? []) as unknown[][]),
    [params, result],
  );
  const metricTypes = useMemo(
    () => Object.fromEntries((result?.columns ?? []).map(c => [c.name, c.type])),
    [result],
  );

  let blocker: string | null = null;
  if (!resolved.ok) blocker = resolved.message;
  else if (!supported) blocker = "This chart type is not available in Sheets. Pick another chart type.";

  const editor = writable && (
    <>
      {viz !== undefined && <SourcePicker tabs={tabs as SheetTab[]} source={viz.source} writable={writable} onChange={onPickSource} />}
      <ChartTypeButton viz={vizType} onPick={onPickType} />
      {descriptor !== undefined && config !== undefined && fieldsReady && (
        <StudioPanel
          descriptor={descriptor}
          config={config}
          onConfigChange={onConfigChange}
          columns={fields.columns}
          metrics={fields.metrics}
          resultColumns={result?.columns ?? []}
          rows={drawnRows}
          temporalUnits={NO_UNITS}
          columnSettings={NO_SETTINGS}
          unitRow={noUnitRow}
          tab="data"
        />
      )}
    </>
  );

  return (
    <div data-testid="chart-pane" className="flex min-h-0 flex-1 flex-col gap-3 overflow-auto p-3 min-[769px]:flex-row min-[769px]:overflow-visible">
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
            <div
              data-testid="chart-preview"
              data-running={String(run.running)}
              className={`flex min-h-0 flex-1 flex-col transition-opacity ${run.running && result !== undefined ? "opacity-60" : ""}`}
            >
              {run.waiting ? (
                <p role="status" className="px-3 py-2 text-sm text-muted-foreground">{WAITING_FOR_SAVE_TEXT}</p>
              ) : (
                <PreviewPane
                  viz={vizType as VizType}
                  params={titledParams}
                  columns={result?.columns ?? []}
                  rows={drawnRows}
                  metricTypes={metricTypes}
                  columnSettings={NO_SETTINGS}
                  conditionalFormatting={[]}
                  isRunning={run.running && result === undefined}
                  error={missing !== undefined ? null : (problem?.message ?? (open.error && forbidden === null ? "The source could not be opened. Try again." : null))}
                  finished={result !== undefined}
                  onRetry={() => {
                    void open.refresh();
                    void queryClient.invalidateQueries({ queryKey: ["sheetsRunViz", ws, workbookId, tab.key] });
                  }}
                  onCellDrill={noDrill}
                  emptyIcon={BarChart3}
                  emptyTitle="No chart yet"
                  emptyHint={writable ? "Pick fields on the left to draw a chart." : "This chart has no fields yet."}
                />
              )}
            </div>
          </>
        )}
      </section>
    </div>
  );
}

/** The chart type chip and Explore's gallery, narrowed to the types Sheets offers. */
function ChartTypeButton({ viz, onPick }: { viz: string; onPick: (next: VizType) => void }) {
  const [open, setOpen] = useState(false);
  const meta = CHART_TYPES.find(t => t.key === viz);
  const Icon = meta?.icon;
  return (
    <>
      <Button variant="outline" size="sm" className="justify-start gap-2" onClick={() => setOpen(true)}>
        {Icon && <Icon aria-hidden className="h-4 w-4 text-primary" />}
        <span>Chart type: {meta?.name ?? viz}</span>
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent bodyClassName="flex flex-col">
          <DialogHeader className="shrink-0"><DialogTitle>Chart type</DialogTitle></DialogHeader>
          <ChartTypeGallery
            types={SHEET_CHART_TYPES}
            selected={isSheetChartType(viz) ? viz : undefined}
            onSelect={k => { onPick(k); setOpen(false); }}
          />
        </DialogContent>
      </Dialog>
    </>
  );
}
