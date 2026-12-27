import { TriangleAlert } from "lucide-react";
import { memo, useRef, type FocusEvent, type KeyboardEvent } from "react";
import type { SheetObject, SheetTab } from "@/api/generated/model";
import type { CellOp } from "../../grid/sheet/types";
import { ChartView } from "../../viz/ChartView";
import type { RunQueue } from "../../viz/runQueue";
import type { ChartObjectDoc } from "./chartOps";
import { ChartMenu, chartMenuParts } from "./ChartMenu";
import { useChartRun } from "./useChartRun";

/** What a chart on a sheet needs from the screen around it. One object for all charts of the sheet; a new one when something in it changed. */
export interface ChartHost {
  workbookId: string;
  /** Everything a chart can read (`chartSourceTabs`). */
  tabs: readonly SheetTab[];
  /** The workbook's run queue; null until it is there, and nothing runs before. */
  queue: RunQueue | null;
  savedRev: number | null;
  /** Sends one change as one undo step; a refusal is said over the sheet. */
  act: (ops: CellOp[]) => void;
  duplicate: (chart: ChartObjectDoc) => void;
  /** Gives the keys back to the sheet. */
  leave: () => void;
  /** Opens the editor for the chart (T7), puts it on a sheet of its own (T8), adds it to a dashboard. Absent: not offered. */
  onEdit?: (id: string) => void;
  onOwnSheet?: (id: string) => void;
  /** Why it cannot have a sheet of its own now. */
  ownSheetWhy: string | null;
  /** Takes the chart out of the workbook, after a question where one is due. */
  remove: (chart: ChartObjectDoc) => void;
  /** For a chart on its own sheet: puts it back, and what that is called. */
  back?: { label: string; run: (id: string) => void };
  onSave?: (chart: ChartObjectDoc) => void;
}

export interface ChartObjectProps {
  chart: ChartObjectDoc;
  /** The sheet's objects, for the stacking order. */
  objects: readonly SheetObject[];
  /** The box as drawn, zoom included. */
  width: number;
  height: number;
  selected: boolean;
  /** On screen; false for one that is mounted just off it. */
  visible: boolean;
  canWrite: boolean;
  /** Its editor is open. */
  editing?: boolean;
  host: ChartHost;
  /** It has the whole sheet: no place among others to change. */
  filled?: boolean;
}

export const BLANK_TEXT = "Pick fields in the editor to draw this chart.";
export const BLANK_READER_TEXT = "This chart has no fields yet.";

/** The name bar over the drawing. */
export const CHART_BAR = 24;

/** A chart that floats over the cells: its name, its menu and its drawing, or the sentence that stands in for it. It never holds a cell. */
export const ChartObject = memo(function ChartObject({ chart, objects, width, height, selected, visible, canWrite, editing = false, host, filled = false }: ChartObjectProps) {
  const root = useRef<HTMLDivElement | null>(null);
  const run = useChartRun({ workbookId: host.workbookId, chart, tabs: host.tabs, queue: host.queue, visible, editing, savedRev: host.savedRev });
  const warnings = run.status.kind === "ok" ? (run.answer?.warnings ?? []).map(w => w.message) : [];
  const parts = chartMenuParts(host, canWrite);
  const hasMenu = parts.edit || parts.change || parts.ownSheet || parts.save;

  // The keys of a selected chart are the chart's: Delete or a letter must not reach the cell selected before it. Undo and redo are the sheet's.
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const key = event.key.toLowerCase();
    if ((event.ctrlKey || event.metaKey) && (key === "z" || key === "y")) return;
    event.stopPropagation();
    if (event.target !== root.current) return;
    if (event.key === "Escape") host.leave();
    else if (canWrite && (event.key === "Delete" || event.key === "Backspace")) {
      event.preventDefault();
      host.remove(chart);
    } else if (parts.edit && event.key === "Enter") host.onEdit!(chart.id);
  };
  const onFocus = (event: FocusEvent) => event.stopPropagation();
  return (
    // Selected and driven as one thing; what is inside (Retry, the menu) has keys of its own.
    // eslint-disable-next-line jsx-a11y/no-static-element-interactions
    <div
      ref={root}
      data-name="chart-object"
      tabIndex={-1}
      className="flex size-full flex-col overflow-hidden rounded-md border bg-background outline-none data-[selected=true]:border-primary data-[selected=true]:ring-1 data-[selected=true]:ring-primary"
      data-selected={selected}
      onKeyDown={onKeyDown}
      onFocus={onFocus}
      onDoubleClick={event => {
        if (parts.edit && !(event.target instanceof Element && event.target.closest("button, a, input") !== null)) host.onEdit!(chart.id);
      }}
      onPointerDown={event => {
        if (!(event.target instanceof Element && event.target.closest("button, a, input") !== null)) root.current?.focus({ preventScroll: true });
      }}
    >
      <div data-name="chart-bar" className="flex shrink-0 items-center gap-1 border-b px-2 select-none" style={{ height: CHART_BAR }}>
        <span className="min-w-0 flex-1 truncate text-xs font-medium" title={chart.name}>
          {chart.name}
        </span>
        {warnings.length > 0 && (
          <span role="img" aria-label={`Warnings: ${warnings.join(" ")}`} title={warnings.join("\n")} className="shrink-0 text-warning">
            <TriangleAlert aria-hidden className="size-3.5" />
          </span>
        )}
        {hasMenu && <ChartMenu chart={chart} objects={objects} host={host} canWrite={canWrite} filled={filled} />}
      </div>
      <div className="min-h-0 flex-1 [&>[data-testid=chart-view]]:rounded-none [&>[data-testid=chart-view]]:border-0">
        {run.blank ? (
          <p className="flex h-full items-center justify-center px-4 text-center text-sm text-muted-foreground">{canWrite ? BLANK_TEXT : BLANK_READER_TEXT}</p>
        ) : (
          <ChartView viz={chart.viz} answer={run.answer} status={run.status} running={run.running} metrics={run.metrics} width={Math.max(0, width - 2)} height={Math.max(0, height - CHART_BAR - 2)} onRetry={run.retry} onCancel={run.cancel} />
        )}
      </div>
    </div>
  );
});
