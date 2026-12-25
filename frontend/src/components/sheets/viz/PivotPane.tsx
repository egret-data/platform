import { VizResultHeader } from "./VizResultHeader";
import { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useParams } from "react-router-dom";
import { AlertTriangle } from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { PivotTable } from "@/components/chart/pivot/PivotTable";
import type { ColumnFormat } from "@/components/chart/format-types";
import type { SheetColumnMeta, SheetTab, SheetViz } from "@/api/generated/model";
import { SourceForbidden } from "../SourceForbidden";
import { vizFields } from "./fields";
import { patchPivot, pivotConfigOf, removeFilterFrom, removeFromZone } from "./pivotOps";
import { pivotCellKeys } from "./linking";
import { PivotEditor, PivotWarnings, pivotFieldsOf } from "./PivotEditor";
import { WAITING_FOR_SAVE_TEXT, useSheetViz } from "./useSheetViz";

const SHOW_PROGRESS_AFTER_MS = 1000;

export interface PivotPaneProps {
  workbookId: string;
  /** The pivot tab (`kind: pivot`, `viz` set). */
  tab: SheetTab;
  /** The data tab it reads: names the "hidden in …" marks and the access panel. */
  sourceTab: SheetTab;
  /** The source tab's columns as the viewer sees them (open response). */
  columns: readonly SheetColumnMeta[];
  /** The source tab's session; `null` until it is open. */
  session: string | null;
  canWrite: boolean;
  /** Every accepted edit, as a whole new viz: the host commits it to doc history (undo/redo) and autosaves. */
  onChange: (viz: SheetViz) => void;
  /** Double-click on a value or total: the cell's dimension values by field id (`null` = blank). Omitted: no drill. */
  onDrill?: (cell: Record<string, string | null>) => void;
  /** The server holds this tab in the saved document (it runs a viz from there); `false` holds the run. Default true. */
  persisted?: boolean;
  /** Changes with each save: a "tab not found" answer that came before it is run again once. */
  savedRev?: number | null;
  /**
   * Where the editor (field list and zones) is drawn: the workbook's side panel. `null` = the panel is closed, so no
   * editor; the result and the viz state stay here. Omitted: the editor is drawn inline beside the result.
   */
  editorHost?: HTMLElement | null;
  /** Reopens the editor in the side panel; given only while it is closed. */
  onOpenEditor?: () => void;
}

/**
 * Pivot tab (spec §8): field list, Rows / Columns / Values / Filters zones, value menu, date grouping, totals, and
 * the result as Explore's `PivotTable`. The viz is controlled by the host; every edit goes up whole, so doc history
 * gives undo/redo and the S1 autosave saves it. The run uses the current viz as a draft, so edits are live before
 * they are saved.
 */
export function PivotPane({ workbookId, tab, sourceTab, columns, session, canWrite, onChange, onDrill, persisted = true, savedRev = null, editorHost, onOpenEditor }: PivotPaneProps) {
  const ws = useParams().workspace ?? "";
  const viz = tab.viz!;
  const cfg = useMemo(() => pivotConfigOf(viz), [viz]);
  const { columns: dsColumns, metrics: dsMetrics } = useMemo(() => vizFields(columns, sourceTab), [columns, sourceTab]);

  const fields = useMemo(() => pivotFieldsOf(columns, sourceTab), [columns, sourceTab]);

  const ready = cfg.rows.length > 0 && cfg.metrics.length > 0;
  const run = useSheetViz({ workbookId, tabKey: tab.key, session, draft: viz, enabled: ready, persisted, savedRev });

  const [slow, setSlow] = useState(false);
  useEffect(() => {
    if (!run.running) return;
    const t = setTimeout(() => setSlow(true), SHOW_PROGRESS_AFTER_MS);
    return () => { clearTimeout(t); setSlow(false); };
  }, [run.running]);

  // The structure (which fields are Rows, Columns, Values) a result was computed for. While the next run is in
  // flight the old result is dimmed, and laying it out under the NEW fields would shuffle it into nonsense: it keeps
  // its own structure until the new answer lands. Presentation (totals, show-as, collapse) stays live.
  const [shown, setShown] = useState<{ rows: string[]; cols: string[]; metrics: string[]; units: Record<string, string> } | null>(null);
  const unitsNow = (viz.params as { spec?: { temporal_units?: Record<string, string> } }).spec?.temporal_units ?? {};
  // Set while rendering (React's "adjust state on a prop change" pattern), only when a landed answer is new.
  const [seen, setSeen] = useState<typeof run.data>(undefined);
  if (run.data !== seen && !run.running) {
    setSeen(run.data);
    if (run.data) setShown({ rows: cfg.rows, cols: cfg.cols, metrics: cfg.metrics, units: unitsNow });
  }
  const layout = shown ?? { rows: cfg.rows, cols: cfg.cols, metrics: cfg.metrics, units: unitsNow };

  const runProblem = run.error; // SheetsProblem: message is already sanitised by sheetsProblem
  const missing = runProblem?.code === "viz_field_missing" ? runProblem.fields : null;
  const removeMissing = () => {
    let next = viz;
    for (const id of runProblem?.fields ?? []) {
      for (const zone of ["rows", "cols"] as const) if (pivotConfigOf(next)[zone].includes(id)) next = removeFromZone(next, zone, id);
      for (const m of pivotConfigOf(next).metrics) if (m.slice(m.indexOf(":") + 1) === id) next = removeFromZone(next, "values", m);
      if ((next.filters ?? []).some((f) => f.column === id)) next = removeFilterFrom(next, id);
    }
    if (next !== viz) onChange(next);
  };

  const columnSettings: Record<string, ColumnFormat> = {};
  for (const c of dsColumns) columnSettings[c.column_name] = { column_title: c.verbose_name } as ColumnFormat;
  for (const m of dsMetrics) columnSettings[m.metric_name] = { column_title: m.verbose_name } as ColumnFormat;
  const units = layout.units;
  const columnTypes = Object.fromEntries(dsColumns.map((c) => [c.column_name, c.data_type]));

  const stale = run.running && run.data !== undefined;

  const editor = (
    <PivotEditor viz={viz} sourceTab={sourceTab} columns={columns} canWrite={canWrite} onChange={onChange}
      inline={editorHost === undefined} />
  );

  return (
    <div className="flex h-full min-h-0 flex-col gap-4 overflow-auto p-4 min-[769px]:flex-row" data-testid="pivot-pane">
      {editorHost === undefined && <aside className="w-full shrink-0 space-y-3 min-[769px]:w-72 min-[769px]:border-r min-[769px]:pr-4">{editor}</aside>}
      {editorHost != null && createPortal(<div className="space-y-3 p-3" data-name="pivot-editor">{editor}</div>, editorHost)}
      <div className="min-w-0 flex-1 space-y-3">
        <VizResultHeader name={tab.name} label="pivot table" onOpenEditor={onOpenEditor} />
        {slow && (
          <div role="status" className="flex items-center gap-2 text-sm text-muted-foreground">
            <span>Calculating the pivot…</span>
            <Button type="button" size="sm" variant="outline" onClick={run.cancel}>Cancel</Button>
          </div>
        )}
        {runProblem?.code === "source_forbidden" && <SourceForbidden ws={ws} object={sourceTab.name} />}
        {missing !== null && (
          <div role="alert" className="flex flex-wrap items-center gap-2 rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">
            <AlertTriangle aria-hidden className="h-4 w-4 shrink-0 text-destructive" />
            <p className="min-w-0 flex-1">{runProblem!.message}</p>
            {canWrite && <Button type="button" size="sm" variant="outline" onClick={removeMissing}>Remove from pivot</Button>}
          </div>
        )}
        {runProblem && runProblem.code !== "source_forbidden" && missing === null && (
          <p role="alert" className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">{runProblem.message}</p>
        )}

        {run.data && <PivotWarnings status={{ warnings: run.data.warnings, maskedFields: run.data.masked_fields }} fields={fields} />}

        {!ready && <p className="text-sm text-muted-foreground">Add a field to Rows and one to Values to see the pivot.</p>}
        {ready && run.waiting && <p role="status" className="text-sm text-muted-foreground">{WAITING_FOR_SAVE_TEXT}</p>}
        {ready && run.data && (
          <div data-testid="pivot-result" data-stale={stale ? "true" : "false"} aria-busy={stale}
            className={cn("min-h-[16rem] overflow-auto transition-opacity", stale && "opacity-50")}>
            <PivotTable
              input={{
                columns: run.data.columns.map((c) => c.name), rows: run.data.rows,
                rowDims: layout.rows, colDims: layout.cols, metrics: layout.metrics,
                showRowTotals: cfg.showRowTotals ?? true, showColTotals: cfg.showColTotals ?? true,
                condense: cfg.condense ?? false, collapsed: new Set(cfg.collapsedRows ?? []),
                sortDims: cfg.sort ?? {}, dimTotals: cfg.dimTotals, showValuesAs: cfg.showValuesAs,
              }}
              columnSettings={columnSettings} columnTypes={columnTypes} temporalUnits={units}
              onCellOpen={onDrill ? (rowPath, colPath) => onDrill(pivotCellKeys(layout.rows, rowPath, layout.cols, colPath)) : undefined}
              onToggleCollapse={canWrite ? (p) => {
                const set = new Set(cfg.collapsedRows ?? []);
                if (!set.delete(p)) set.add(p);
                onChange(patchPivot(viz, { collapsedRows: [...set] }));
              } : undefined}
            />
          </div>
        )}
      </div>
    </div>
  );
}
