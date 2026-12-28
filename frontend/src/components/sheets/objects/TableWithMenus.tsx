import type { GridSelection, Rectangle } from "@glide-grid";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject, type SyntheticEvent } from "react";
import { createPortal } from "react-dom";
import type { SortSpec } from "@/api/generated/model";
import { ColumnMenu, type MenuAnchor } from "../ColumnMenu";
import type { ColumnActions } from "../ColumnsPanel";
import { columnTitle, removeFilter, sortFilterKey, viewColumns } from "../doc/docOps";
import { editTable, tableTab, type TableObject as TableObjectDoc } from "../doc/objects";
import { sortRefusal, unsortableText } from "../sheetErrors";
import { useFocusAfterMenu } from "../useFocusAfterMenu";
import { tableActions } from "./tableActions";
import { TableFilters } from "./TableFilters";
import type { LiveTables } from "./liveTables";
import { TableObject, type TableHandle, type TableObjectProps, type TableRead } from "./TableObject";

export interface TableWithMenusProps extends Omit<TableObjectProps, "handleRef" | "onHeaderMenu" | "onRead" | "onSelection"> {
  handle: RefObject<TableHandle | null>;
  /** One change of this table; false when it was refused (and said). */
  onChange?: (id: string, fn: (table: TableObjectDoc) => TableObjectDoc) => Promise<boolean>;
  /** Where it says what it has read and what is selected in it. */
  live?: LiveTables;
}

/** The menus and lists below are children of the table to React only; that they have the focus does not mean the person left it. */
const keepIn = (event: SyntheticEvent) => event.stopPropagation();

/**
 * A connected table with what its headers and its caption offer: the column menu, and filter chips before the table's own menu. A sort the
 * source cannot do is taken back and explained; all of it is kept per table, so what one does never shows on another.
 */
export function TableWithMenus({ handle, onChange, live, ...table }: TableWithMenusProps) {
  const { table: doc, canWrite, box, zoom = 1 } = table;
  const rules = table.rules ?? table.header?.cond_formats;
  const { id } = doc;
  const may = canWrite && onChange !== undefined;
  const [read, setRead] = useState<TableRead>({ source: null, meta: null, asOf: null, error: null });
  const [picked, setPicked] = useState<GridSelection | null>(null);
  const [menu, setMenu] = useState<({ column: string } & MenuAnchor) | null>(null);
  const menuNow = useRef(menu);
  useLayoutEffect(() => {
    menuNow.current = menu;
  });
  /** Why the last sort was taken back: in the menu it was picked from, else (`below`) under the table. */
  const [refused, setRefused] = useState<{ column: string; text: string; below: boolean } | null>(null);
  const [unsortable, setUnsortable] = useState<ReadonlySet<string>>(() => new Set());
  const attempt = useRef<{ column: string; before: SortSpec[]; anchor: MenuAnchor } | null>(null);

  const columns = useMemo(() => (read.meta === null ? [] : viewColumns(tableTab(doc), read.meta)), [doc, read.meta]);
  const titles = useMemo(() => new Map(columns.map(c => [c.id, columnTitle(c)])), [columns]);
  useEffect(() => {
    live?.set(id, { source: read.source, meta: read.meta, columns: columns.filter(c => !c.hidden), asOf: read.asOf, selection: picked, rules });
  }, [columns, id, live, picked, read, rules]);
  useEffect(() => () => live?.rest(id), [id, live]);
  const change = useCallback((fn: (t: TableObjectDoc) => TableObjectDoc) => (onChange === undefined ? Promise.resolve(false) : onChange(id, fn)), [id, onChange]);

  const actions = useMemo((): ColumnActions => {
    const own = tableActions({ meta: read.meta ?? [], table: doc, change: fn => void change(fn) });
    return {
      ...own,
      sort: (column, dir) => {
        const mine = dir === null || menu === null ? null : { column, before: doc.sort ?? [], anchor: { x: menu.x, y: menu.y } };
        attempt.current = mine;
        own.sort(column, dir);
      },
    };
  }, [change, doc, menu, read.meta]);

  // Each refusal is handled once: the sort goes back to what it was, and Sort is off for that column from then on.
  const handled = useRef<unknown>(null);
  useEffect(() => {
    const refusal = read.error === null ? null : sortRefusal(read.error, doc.sort ?? []);
    if (refusal?.kind !== "column" || handled.current === read.error || onChange === undefined || !canWrite) return;
    handled.current = read.error;
    const pick = attempt.current;
    attempt.current = null;
    const column = refusal.column ?? pick?.column ?? null;
    if (column === null) return;
    const before = pick?.column === column ? pick.before : null;
    setUnsortable(known => new Set(known).add(column));
    void change(t => editTable(t, tab => ({ ...tab, sort: before ?? (tab.sort ?? []).filter(s => s.column !== column) })));
    // A menu opened since then, or a filter being typed, is not taken away.
    const again = pick !== null && before !== null && menuNow.current === null;
    setRefused({ column, text: unsortableText(titles.get(column) ?? column), below: !again });
    if (again) setMenu({ column, ...pick.anchor });
  }, [canWrite, change, doc.sort, onChange, read.error, titles]);

  // Other rows come first now.
  const order = sortFilterKey(tableTab(doc));
  const shownOrder = useRef(order);
  useEffect(() => {
    if (shownOrder.current === order) return;
    shownOrder.current = order;
    handle.current?.scrollToRow(0);
  }, [handle, order]);

  const { give: giveFocus, keep: keepFocus } = useFocusAfterMenu(() => handle.current?.focus());
  const openMenu = useCallback((column: string, at: Rectangle | undefined) => {
    keepFocus();
    setRefused(null);
    setMenu({ column, x: at?.x ?? 0, y: at === undefined ? 0 : at.y + at.height });
  }, [keepFocus]);

  const shown = menu === null ? undefined : columns.find(c => c.id === menu.column);
  const chips = (
    // eslint-disable-next-line jsx-a11y/no-static-element-interactions
    <div className="contents" onFocus={keepIn}>
      <TableFilters filters={doc.filters ?? []} titles={titles} canWrite={may} width={box.w} zoom={zoom} onRemove={column => void change(t => editTable(t, tab => removeFilter(tab, column)))} />
    </div>
  );
  return (
    <>
      <TableObject {...table} handleRef={handle} chips={chips} onRead={setRead} onSelection={setPicked} onHeaderMenu={may ? openMenu : undefined} />
      {menu !== null &&
        shown !== undefined &&
        // On the page itself: the table sits in a moved (transformed) layer, where "fixed" is counted from that layer.
        createPortal(
          // eslint-disable-next-line jsx-a11y/no-static-element-interactions
          <div className="contents" onFocus={keepIn} onPointerDown={keepIn}>
            <ColumnMenu
              key={`${menu.column}:${menu.x}:${menu.y}`}
              column={shown}
              anchor={menu}
              sort={doc.sort?.[0]}
              actions={actions}
              canWrite={may}
              sortable={!unsortable.has(menu.column)}
              notice={refused?.below === false && refused.column === menu.column ? refused.text : null}
              onClose={() => {
                setMenu(null);
                setRefused(why => (why?.below === true ? why : null));
                giveFocus();
              }}
            />
          </div>,
          document.body,
        )}
      {refused?.below === true && (
        <p role="alert" className="absolute inset-x-0 bottom-0 z-10 border-t bg-background p-2 text-sm text-destructive">
          {refused.text}
        </p>
      )}
    </>
  );
}
