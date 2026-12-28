import { useMemo, useRef, type ReactNode } from "react";
import type { CondRule, ObjectHeader, PivotExtent, SheetObject } from "@/api/generated/model";
import { tableTab, type TableObject as TableObjectDoc } from "../doc/objects";
import type { CellOp } from "../grid/sheet/types";
import type { SheetThemeMode } from "../grid/theme/sheetTheme";
import { pivotFieldsOf } from "../viz/PivotEditor";
import type { Box } from "./geometry";
import { hostCanvas } from "./hostCanvas";
import { ChartObject, type ChartHost } from "./chart/ChartObject";
import { revealObject } from "./chart/chartKeys";
import type { ChartObjectDoc } from "./chart/chartOps";
import { HostObjects, type HostGeometry } from "./HostObjects";
import { PivotBadge } from "./pivot/PivotBadge";
import type { PivotPlace } from "./pivot/pivotPlaces";
import type { PivotCells } from "./pivot/usePivotCells";
import type { TableTold } from "./TableObject";
import type { TableBridge } from "./useTableBridge";
import type { TableHandle } from "./TableObject";
import { TableWithMenus, type TableWithMenusProps } from "./TableWithMenus";
import { useEnterTable, type EnterRequest } from "./useEnterTable";

export interface SheetTablesProps {
  host: HostGeometry;
  /** The way of the keys between the cells and the tables. */
  bridge?: TableBridge;
  ws: string;
  workbookId: string;
  objects: readonly SheetObject[];
  /** What the sheet's open said of its objects for this viewer. */
  headers: readonly ObjectHeader[];
  mode: SheetThemeMode;
  canWrite: boolean;
  gridlines?: boolean;
  /** The selected object of the sheet; null while its cells are what is selected. */
  selectedId: string | null;
  onSelect: (id: string | null) => void;
  /** The sheet's pivots as this viewer sees them, and the calls that calculate them. */
  places?: readonly PivotPlace[];
  pivots?: Pick<PivotCells, "phase" | "run">;
  /** Given where tables and charts may be moved: takes each drop. `refusal`: why the last one was refused. */
  onDrop?: (ops: CellOp[], type: "table" | "chart") => Promise<unknown>;
  refusal?: string | null;
  onDismiss?: () => void;
  /** The menu in a table's caption (G6: Extract, Explode). */
  tableMenu?: (table: TableObjectDoc) => ReactNode;
  /** Go into this table at its first cell (it was just inserted); `onEntered` ends the request. */
  enter?: EnterRequest | null;
  onEntered?: () => void;
  /** One change of a table, made on the newest one: header menus and filter chips. */
  onChange?: TableWithMenusProps["onChange"];
  live?: TableWithMenusProps["live"];
  again?: number;
  onGoToRow?: () => void;
  /** What the sheet's charts need of the screen (G5); without it none is drawn. */
  charts?: ChartHost;
  /** They may be changed here: not on a phone, also for a writer. */
  canWriteCharts?: boolean;
  /** A chart with the changes of its editor, and which one that is. */
  shownChart?: (chart: ChartObjectDoc) => ChartObjectDoc;
  editedChart?: string | null;
  /** The tables' conditional formats as edited since the open (G7b), and who hears what each table says of them. */
  rulesOf?: (id: string) => readonly CondRule[] | undefined;
  onTold?: (id: string, told: TableTold) => void;
  /** A phone: a chart fits the screen, and a tap opens it over all of it. */
  phone?: boolean;
}

const NO_PLACES: readonly PivotPlace[] = [];
const NOTHING = () => undefined;

/**
 * The connected tables of a sheet, over its cells, and what its pivots say of themselves: their values are cells of the sheet.
 * Its charts float over both. A table that fills its sheet is drawn as a data tab (`FillTablePane`); a chart that does (G5 T8) is not drawn here.
 */
export function SheetTables({ host, bridge, ws, workbookId, objects, headers, mode, canWrite, gridlines, selectedId, onSelect, places = NO_PLACES, pivots, onDrop, refusal = null, onDismiss, tableMenu, enter = null, onEntered = NOTHING, onChange, live, again, onGoToRow, charts, canWriteCharts = canWrite, shownChart, editedChart = null, rulesOf, onTold, phone = false }: SheetTablesProps) {
  const placeOf = useMemo(() => new Map(places.map(p => [p.id, p] as const)), [places]);
  const withCharts = charts !== undefined;
  const shown = useMemo(() => objects.filter(o => (o.type === "table" && o.fill_sheet !== true) || (o.type === "pivot" && placeOf.has(o.id)) || (o.type === "chart" && o.fill_sheet !== true && withCharts)), [objects, placeOf, withCharts]);
  const extents = useMemo(() => new Map(places.map((p): [string, PivotExtent] => [p.id, { rows: p.range.r1 - p.range.r0 + 1, cols: p.range.c1 - p.range.c0 + 1 }])), [places]);
  const described = useMemo(() => new Map(headers.map(h => [h.id, h] as const)), [headers]);
  const fieldsOf = (id: string) => {
    const table = objects.find((o): o is TableObjectDoc => o.type === "table" && o.id === id);
    return table === undefined ? [] : pivotFieldsOf(described.get(id)?.columns ?? [], tableTab(table));
  };
  // What is drawn on a badge's button goes with it: the keys belong to the sheet again.
  const run = (ids?: readonly string[]) => {
    pivots?.run(ids);
    hostCanvas(host.frame.current)?.focus();
  };
  const { frame } = host;
  const leaveTo = bridge?.leave;
  // The keys go to the cell a chart begins on, or into the table over that cell; and from one chart to the next, wherever it is.
  const chartHost = useMemo<ChartHost | undefined>(
    () =>
      charts && {
        ...charts,
        leave: at => (at === undefined || leaveTo === undefined ? charts.leave(at) : leaveTo(at)),
        goTo: id => {
          const object = frame.current?.querySelector(`[data-object-id="${CSS.escape(id)}"]`);
          const next = object?.querySelector<HTMLElement>("[data-name='chart-object']");
          if (next == null) return charts.goTo?.(id);
          onSelect(id);
          revealObject(object, frame.current!.querySelector<HTMLElement>(".dvn-scroller"));
          next.focus({ preventScroll: true });
        },
      },
    [charts, frame, leaveTo, onSelect],
  );
  if (shown.length === 0) return null;
  return (
    <>
    <HostObjects
      {...host}
      objects={shown}
      extents={extents}
      selectedId={selectedId}
      onSelect={onSelect}
      onPress={bridge?.hold}
      onDrop={onDrop}
      fit={phone}
      onSay={chartHost?.say}
      onLost={chartHost?.leave}
      renderObject={(o, box, s) =>
        o.type === "chart" ? (
          <ChartObject chart={shownChart?.(o) ?? o} editing={editedChart === o.id} objects={objects} width={box.w} height={box.h} selected={s.selected} visible={s.visible} canWrite={canWriteCharts} phone={phone} host={chartHost!} />
        ) : o.type === "pivot" ? (
          <PivotBadge ws={ws} place={placeOf.get(o.id)!} phase={pivots?.phase ?? "idle"} fields={"tab" in o.viz.source ? fieldsOf(o.viz.source.tab) : []} onRun={run} rowHeight={host.rowHeight(o.anchor.r)} />
        ) : (
          <Placed rules={rulesOf?.(o.id)} onTold={onTold} movable={onDrop !== undefined} bridge={bridge} table={o as TableObjectDoc} box={box} host={host} active={s.selected} ws={ws} workbookId={workbookId} header={described.get(o.id) ?? null} onSelect={onSelect} mode={mode} canWrite={canWrite} gridlines={gridlines} menu={tableMenu?.(o as TableObjectDoc)} enter={enter} onEntered={onEntered} onChange={onChange} live={live} again={again} onGoToRow={onGoToRow} />
        )
      }
    />
      {refusal !== null && (
        <div role="alert" data-name="object-refusal" className="absolute bottom-2 left-1/2 z-30 flex max-w-[640px] -translate-x-1/2 items-start gap-3 rounded-md border border-destructive/40 bg-popover px-3 py-2 text-sm text-destructive shadow-md">
          <span>{refusal}</span>
          <button
            type="button"
            className="shrink-0 text-xs text-muted-foreground hover:text-foreground"
            onClick={() => {
              onDismiss?.();
              hostCanvas(host.frame.current)?.focus();
            }}
          >
            Dismiss
          </button>
        </div>
      )}
    </>
  );
}

function Placed({ table, box, host, active, onSelect, enter, onEntered, ...rest }: { table: TableObjectDoc; box: Box; host: HostGeometry; active: boolean } & Pick<SheetTablesProps, "ws" | "workbookId" | "mode" | "bridge" | "canWrite" | "gridlines" | "onSelect" | "onChange" | "live" | "again" | "onGoToRow" | "onTold"> & Required<Pick<SheetTablesProps, "enter" | "onEntered">> & { rules?: readonly CondRule[]; header: ObjectHeader | null; movable: boolean; menu?: ReactNode }) {
  const { r, c } = table.anchor;
  const handle = useRef<TableHandle | null>(null);
  useEnterTable({ id: table.id, handle, request: enter, onSelect, onEntered });
  const { cols } = table.size;
  const { columns } = host;
  const colWidths = useMemo(() => columns.slice(c, c + Math.max(1, cols)).map(x => x.width), [columns, c, cols]);
  return <TableWithMenus {...rest} onSelect={onSelect} handle={handle} table={table} box={box} active={active} colWidths={colWidths} captionHeight={host.rowHeight(r)} headerHeight={host.rowHeight(r + 1)} zoom={host.zoom} />;
}
