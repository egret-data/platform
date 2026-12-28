import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import type { CellOp } from "../../grid/sheet/types";
import { chartSourceTabs } from "../../viz/chartSource";
import type { RunQueue } from "../../viz/runQueue";
import { formatAddress } from "../../shell/nameBoxParse";
import { SaveDialog } from "../../viz/SaveToDashboard";
import { hostCanvas } from "../hostCanvas";
import { chartFrame } from "./chartKeys";
import { chartOps, type ChartObjectDoc } from "./chartOps";
import type { ChartHost } from "./ChartObject";

export interface ChartSelect {
  id: string;
  seq: number;
  focus?: boolean;
}

/** What the workbook screen gives the charts of its open sheet. */
export interface ChartScreen {
  doc: WorkbookDoc;
  queue: RunQueue | null;
  savedRev: number | null;
  /** The person may add a chart to a dashboard. */
  canSave: boolean;
  /** Opens the editor of a chart (T7) and puts one on a sheet of its own (T8); absent: not offered. */
  onEdit?: (id: string) => void;
  onOwnSheet?: (id: string) => void;
  /** Why no chart can have a sheet of its own now. */
  ownSheetWhy?: string | null;
  /** The chart that fills the open sheet goes back to another one. */
  back?: ChartHost["back"];
  /** Deletes a chart, after a question when a dashboard shows it; absent: deleted at once. */
  onDelete?: (chart: ChartObjectDoc) => void;
  /** A chart with what its editor changed and the document does not hold yet. */
  shown?: (chart: ChartObjectDoc) => ChartObjectDoc;
  /** The chart whose editor is open. */
  editing?: string | null;
  /** Selects this chart once it is on the sheet: it was just inserted, or asked for by its name, and then it also takes the focus. */
  select?: ChartSelect | null;
  /** Goes to a chart of this sheet that is too far away to be there yet. */
  onGoTo?: (id: string) => void;
}

/** The host of a sheet's charts; and, to be drawn beside them, the dialog that adds one to a dashboard and the line a screen reader hears. */
export function useChartHost({ screen, ws, workbookId, objects, drop }: { screen: ChartScreen | undefined; ws: string; workbookId: string; objects: readonly SheetObject[]; drop: (ops: CellOp[], noun: "chart") => Promise<void> }): { host: ChartHost | undefined; dialog: ReactNode } {
  const [saving, setSaving] = useState<ChartObjectDoc | null>(null);
  const docNow = useRef(screen?.doc);
  useEffect(() => {
    docNow.current = screen?.doc;
  });
  const doc = screen?.doc;
  const tabs = useMemo(() => (doc === undefined ? [] : chartSourceTabs(doc)), [doc]);
  const { queue = null, savedRev = null, canSave = false, onEdit, onOwnSheet, ownSheetWhy = null, back, onDelete, onGoTo } = screen ?? {};
  const live = useRef<HTMLDivElement | null>(null);
  // Written past React: a sentence draws no chart again.
  const say = useCallback((text: string) => {
    if (live.current !== null) live.current.textContent = text;
  }, []);
  const act = useCallback((ops: CellOp[]) => void (ops.length > 0 && drop(ops, "chart")), [drop]);
  const leave = useCallback(() => hostCanvas(document.querySelector("[data-name='sheet-tab-grid']"))?.focus(), []);
  const hasScreen = screen !== undefined;
  const host = useMemo<ChartHost | undefined>(
    () =>
      hasScreen
        ? {
            workbookId,
            tabs,
            queue,
            savedRev,
            act,
            leave,
            duplicate: chart => {
              if (docNow.current === undefined) return;
              const ops = chartOps.duplicate(docNow.current, chart);
              act(ops);
              for (const op of ops) if (op.op === "object_insert") say(`Copied as ${op.object.name}, at ${formatAddress(op.object.anchor.r, op.object.anchor.c)}`);
            },
            say,
            goTo: onGoTo,
            onEdit,
            onOwnSheet,
            ownSheetWhy,
            back,
            remove: chart => {
              if (onDelete !== undefined) return onDelete(chart);
              act(chartOps.remove(chart));
              leave();
            },
            onSave: canSave ? setSaving : undefined,
          }
        : undefined,
    [hasScreen, workbookId, tabs, queue, savedRev, act, leave, say, onEdit, onOwnSheet, ownSheetWhy, back, onDelete, onGoTo, canSave],
  );
  // Deleted meanwhile, there is nothing to add.
  const open = saving !== null && objects.some(o => o.id === saving.id) ? saving : null;
  const dialog = (
    <>
      {hasScreen && <div ref={live} aria-live="polite" data-name="chart-live" className="sr-only" />}
      {open !== null && <SaveDialog ws={ws} workbookId={workbookId} tabKey={open.id} tabName={open.name} onClose={() => setSaving(null)} onCloseFocus={() => chartFrame(open.id)?.focus({ preventScroll: true })} />}
    </>
  );
  return { host, dialog };
}
