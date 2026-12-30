import { cellsStateOf } from "../grid/sheet/cellsState";
import { useEffect, useMemo } from "react";
import type { SheetSnapshot } from "@/api/generated/model";
import type { SheetTabPaneProps } from "../grid/sheet/SheetTabPane";
import { SheetCellSource } from "../grid/sheet/SheetCellSource";
import { SheetOpsBanner } from "../grid/sheet/SheetOpsBanner";
import { useSheetOps } from "../grid/sheet/useSheetOps";

export interface FillTablePaneProps
  extends Pick<SheetTabPaneProps, "ws" | "workbookId" | "tab" | "currentRev" | "onRev" | "onObjects" | "onConflict" | "reloadWorkbook" | "refreshRev" | "exclusive" | "gate" | "user" | "layoutRev" | "onDocStep" | "onOps" | "onCellsState" | "steps" | "tabNames" | "tabKeys" | "coedit"> {
  /** The workbook moved under the table: its rows are to be read again. */
  onReload: () => void;
}

/** A sheet one table fills shows no cell of its own, so none is asked for. */
const NO_CELLS: SheetSnapshot = { rows: 1, cols: 1, cells: [], styles: [], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false };

/**
 * The write side of a sheet that one table fills. The table itself is drawn as a data tab always was (`SheetGrid`, its menus and
 * status bar); what changes it is an op on the sheet, through the same queue, undo stack and messages as any other sheet's.
 */
export function FillTablePane({ tab, onOps, onCellsState, onReload, tabNames, tabKeys, ...rest }: FillTablePaneProps) {
  const source = useMemo(() => new SheetCellSource(NO_CELLS, { tab }), [tab]);
  const ops = useSheetOps({ ...rest, tab, session: null, rev: rest.currentRev(), source, onReload, tabNames: () => tabNames ?? [], tabKeys: () => tabKeys ?? [] });
  const { ask, canUndo, canRedo, undo, redo, idle, settled, recordDocStep } = ops;
  const cellsState = cellsStateOf(ops);
  useEffect(() => onCellsState?.(cellsState), [cellsState, onCellsState]);
  useEffect(() => () => onCellsState?.(null), [onCellsState]);
  useEffect(() => {
    onOps?.({ ...ops });
    // `ops` is a new object each render; what the screen uses is below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ask, canUndo, canRedo, undo, redo, idle, settled, recordDocStep, onOps]);
  useEffect(() => () => onOps?.(null), [onOps]);
  return <SheetOpsBanner ops={ops} />;
}
