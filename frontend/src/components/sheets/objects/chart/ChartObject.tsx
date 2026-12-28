import { TriangleAlert } from "lucide-react";
import { memo, useEffect, useId, useRef, useState, type FocusEvent, type KeyboardEvent } from "react";
import type { Anchor, SheetObject, SheetTab } from "@/api/generated/model";
import type { CellOp } from "../../grid/sheet/types";
import { CANCEL_AFTER_MS, CHART_VIEW_TEXT, ChartView, chartSentence } from "../../viz/ChartView";
import { isMacPlatform, match } from "../../shell/keymap";
import type { RunQueue } from "../../viz/runQueue";
import type { ChartObjectDoc } from "./chartOps";
import { ChartDataDialog, ChartFullScreen } from "./ChartDialogs";
import { chartLabel, chartsInOrder } from "./chartKeys";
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
  /** Gives the keys back to the sheet, at this cell. */
  leave: (at?: Anchor) => void;
  /** Goes to another chart of the sheet. */
  goTo?: (id: string) => void;
  /** Tells a screen reader, once. */
  say: (text: string) => void;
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
  /** On a phone a tap opens it over the whole screen. */
  phone?: boolean;
}

export const BLANK_TEXT = "Pick fields in the editor to draw this chart.";
export const BLANK_READER_TEXT = "This chart has no fields yet.";

const NO_DATA_WHY = "There is no data to show";

/** The name bar over the drawing. */
export const CHART_BAR = 24;

/** A chart that floats over the cells: its name, its menu and its drawing, or the sentence that stands in for it. It never holds a cell. */
export const ChartObject = memo(function ChartObject({ chart, objects, width, height, selected, visible, canWrite, editing = false, host, filled = false, phone = false }: ChartObjectProps) {
  const root = useRef<HTMLDivElement | null>(null);
  const run = useChartRun({ workbookId: host.workbookId, chart, tabs: host.tabs, queue: host.queue, visible, editing, savedRev: host.savedRev });
  const warnings = run.status.kind === "ok" ? (run.answer?.warnings ?? []).map(w => w.message) : [];
  const parts = chartMenuParts(host, canWrite);
  const [menuOpen, setMenuOpen] = useState(false);
  const [shown, setShown] = useState<"data" | "full" | null>(null);
  const dialog = { onClose: () => setShown(null), onCloseFocus: () => root.current?.focus({ preventScroll: true }) };
  const bodyId = useId();
  const sentence = run.blank ? (canWrite ? BLANK_TEXT : BLANK_READER_TEXT) : chartSentence(run.status, run.running, run.answer);
  useSpokenState({ name: chart.name, sentence, loading: run.running, selected, say: host.say });

  // The keys of a selected chart are the chart's: Delete or a letter must not reach the cell selected before it. Undo and redo are the sheet's.
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const key = event.key.toLowerCase();
    if ((event.ctrlKey || event.metaKey) && (key === "z" || key === "y")) return;
    // Nor are the ones that leave the grid or the sheet: F6, the menus' letters, Alt+↓.
    if (match(event.nativeEvent, "shell", isMacPlatform()) !== null || match(event.nativeEvent, "tabs", isMacPlatform()) !== null) return;
    event.stopPropagation();
    if (event.target !== root.current) return;
    const run = keyAction(event, key);
    if (run === null) return;
    event.preventDefault();
    if (!event.repeat || event.key === "Tab") run();
  };
  /** What a key does on the chart itself. The arrows are `useChartNudge`'s; null: nothing, and the browser has it. */
  const keyAction = (event: KeyboardEvent, key: string): (() => void) | null => {
    if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) return () => setMenuOpen(true);
    if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && key === "d") return canWrite && !filled ? () => host.duplicate(chart) : null;
    if (event.ctrlKey || event.metaKey || event.altKey) return null;
    switch (event.key) {
      case "Escape":
        return () => host.leave(chart.anchor);
      case "Delete":
      case "Backspace":
        return canWrite ? () => host.remove(chart) : null;
      case "Enter":
        return parts.edit ? () => host.onEdit!(chart.id) : phone && !filled ? () => setShown("full") : null;
      case "Tab": {
        // Alone on its sheet it is no stop among others.
        if (filled) return null;
        const order = chartsInOrder(objects);
        const next = order[order.findIndex(c => c.id === chart.id) + (event.shiftKey ? -1 : 1)];
        return () => (next === undefined ? host.leave(chart.anchor) : host.goTo?.(next.id));
      }
      default:
        return null;
    }
  };
  const onFocus = (event: FocusEvent) => event.stopPropagation();
  return (
    // Selected and driven as one thing; what is inside (Retry, the menu) has keys of its own.
    // eslint-disable-next-line jsx-a11y/no-noninteractive-element-interactions, jsx-a11y/click-events-have-key-events
    <div
      ref={root}
      data-name="chart-object"
      role="group"
      aria-label={chartLabel(chart, objects)}
      aria-describedby={sentence === null ? undefined : bodyId}
      tabIndex={-1}
      className="flex size-full flex-col overflow-hidden rounded-md border bg-background outline-none data-[selected=true]:border-primary data-[selected=true]:ring-1 data-[selected=true]:ring-primary"
      data-selected={selected}
      onKeyDown={onKeyDown}
      onFocus={onFocus}
      onClick={event => {
        // React hands on the clicks in what the chart opened, which lies elsewhere on the page.
        if (phone && !filled && event.target instanceof Element && root.current?.contains(event.target) === true && event.target.closest("button, a, input") === null) setShown("full");
      }}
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
        <ChartMenu chart={chart} objects={objects} host={host} canWrite={canWrite} filled={filled} open={menuOpen} onOpen={setMenuOpen} onData={() => setShown("data")} dataWhy={sentence === null ? null : NO_DATA_WHY} />
      </div>
      <div id={bodyId} className="min-h-0 flex-1 [&>[data-testid=chart-view]]:rounded-none [&>[data-testid=chart-view]]:border-0">
        {run.blank ? (
          <p className="flex h-full items-center justify-center px-4 text-center text-sm text-muted-foreground">{canWrite ? BLANK_TEXT : BLANK_READER_TEXT}</p>
        ) : (
          <ChartView viz={chart.viz} answer={run.answer} status={run.status} running={run.running} metrics={run.metrics} width={Math.max(0, width - 2)} height={Math.max(0, height - CHART_BAR - 2)} onRetry={run.retry} onCancel={run.cancel} />
        )}
      </div>
      {shown === "data" && <ChartDataDialog chart={chart} run={run} sentence={sentence} {...dialog} />}
      {shown === "full" && <ChartFullScreen chart={chart} run={run} sentence={sentence} {...dialog} />}
    </div>
  );
});

/** Tells a screen reader when the chart it is on changes what it shows: each state once, and a calculation only when it takes long. */
function useSpokenState({ name, sentence, loading, selected, say }: { name: string; sentence: string | null; loading: boolean; selected: boolean; say: (text: string) => void }) {
  const state = loading ? CHART_VIEW_TEXT.loading : (sentence ?? "ready");
  const heard = useRef(state);
  useEffect(() => {
    // What it shows as the person comes to it is in its description.
    if (!selected) heard.current = state;
    if (heard.current === state) return;
    const tell = () => {
      heard.current = state;
      say(`${name}: ${state}`);
    };
    if (!loading) return tell();
    const timer = setTimeout(tell, CANCEL_AFTER_MS);
    return () => clearTimeout(timer);
  }, [name, state, loading, selected, say]);
}
