import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import type { CommentThread } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import CommentsPanel, { ThreadList, type CommentsPanelProps, type RowsMode } from "./CommentsPanel";
import { findRow, keyProblem, rowPlace, rowValues, titleOf } from "./rowKey";
import { RowKeyDialog } from "./RowKeyDialog";
import { activeTable, useRowState, type RowSession, type RowStore, type RowTarget, type TableOnScreen } from "./rowStore";
import { ROW_KEY_MISSING_TEXT, ROW_KEY_NOT_UNIQUE_TEXT } from "./useComments";

export interface CommentsPaneProps extends CommentsPanelProps {
  store: RowStore;
  /** This person may change the workbook, so also choose a row key. */
  canWrite: boolean;
}

/**
 * The comments pane. While a connected table is what the person works in, it is about that table's rows, and the comments on
 * cells are one press away; else it is the comments of the workbook's cells and rows.
 */
export default function CommentsPane({ store, canWrite, ...cells }: CommentsPaneProps) {
  const table = useRowState(store, activeTable, null);
  const session = useRowState(store, s => (table === null ? null : (s.sessions[table.object] ?? null)), null);
  const [cellsOf, setCellsOf] = useState<string | null>(null);
  const asked = useRowState(store, s => s.asked, null);
  const [seen, setSeen] = useState(asked);
  if (asked !== seen) {
    setSeen(asked);
    setCellsOf(null);
  }
  if (table === null || session === null || !session.shown) return <CommentsPanel {...cells} />;
  const onCells = cellsOf === table.object && cells.comments.visible;
  return (
    <>
      {cells.comments.visible && (
        <div role="group" aria-label="Comments on" className="flex gap-1 border-b p-2" data-name="comments-scope">
          {[
            { on: !onCells, label: `Rows of ${table.name}`, choose: () => setCellsOf(null) },
            { on: onCells, label: "Cells", choose: () => setCellsOf(table.object) },
          ].map(s => (
            <Button key={s.label} type="button" size="sm" variant="ghost" aria-pressed={s.on} className={cn("h-7 min-w-0 px-2 text-xs", s.on && "bg-muted font-semibold")} onClick={s.choose}>
              <span className="truncate">{s.label}</span>
            </Button>
          ))}
        </div>
      )}
      {onCells ? <CommentsPanel {...cells} /> : <RowComments key={table.object} store={store} table={table} session={session} canWrite={canWrite} {...cells} />}
    </>
  );
}

function RowComments({ store, table, session, canWrite, tabName, onShare, focusKey = 0 }: CommentsPaneProps & { table: TableOnScreen; session: RowSession }) {
  const { comments } = session;
  const { source, columns, row, object, name } = table;
  const key = session.key.status === "ready" ? session.key.columns : [];
  const hasKey = key.length > 0;

  // The selected row, once it is loaded; its values stay the same object while nothing in them changed.
  const read = useCallback(() => (row === null ? null : JSON.stringify(rowValues(source, columns, row))), [source, columns, row]);
  const watch = useCallback((onChange: () => void) => source.subscribe(onChange), [source]);
  const text = useSyncExternalStore(watch, read, read);
  const picked = useMemo<RowTarget | null>(() => {
    const values = text === null ? null : (JSON.parse(text) as RowTarget["values"] | null);
    return values === null || row === null ? null : { object, row, values };
  }, [text, row, object]);
  const problem = picked === null || !hasKey ? null : keyProblem(key, columns, picked.values);
  const target = problem === null && hasKey ? picked : null;
  const noTarget = !hasKey ? (canWrite ? "Choose the row key first." : ROW_KEY_MISSING_TEXT) : (problem ?? (row === null ? "Select a row of this table to comment on it." : "This row is still loading."));

  // Each "Comment on this row" is answered once: with the key dialog when an editor has to choose one first, else with the box.
  const [dialog, setDialog] = useState<"choose" | "repeats" | null>(null);
  const [boxFocus, setBoxFocus] = useState(0);
  const [backToBox, setBackToBox] = useState(0);
  const asked = useRowState(store, s => (s.asked?.object === object ? s.asked.seq : 0), 0);
  const [answered, setAnswered] = useState(0);
  useEffect(() => store.answered(asked), [store, asked]);
  if (asked !== 0 && asked !== answered) {
    setAnswered(asked);
    if (!hasKey && canWrite) setDialog("choose");
    else setBoxFocus(n => n + 1);
  }

  const [lost, setLost] = useState(false);
  const onShow = (thread: CommentThread) => {
    const at = findRow(thread, columns, source);
    setLost(at === null);
    if (at !== null) table.show(at);
  };
  const linked = useRowState(store, s => (s.linked?.anchor.tab === object ? s.linked : null), null);

  const mode: RowsMode<RowTarget> = {
    target,
    noTarget,
    placeText: t => rowPlace(name, columns, { columns: [...key], values: key.map(id => t.values[id] ?? "") }),
    create: async (t, body, mentions) => {
      const answer = await session.create(t, body, mentions);
      if (canWrite && answer === ROW_KEY_NOT_UNIQUE_TEXT) setDialog("repeats");
      if (canWrite && answer === ROW_KEY_MISSING_TEXT) setDialog("choose");
      return answer;
    },
    findPeople: t => (t === null ? null : session.peopleForRow(t)),
    actions: { findPeopleFor: session.peopleForThread, placeText: thread => rowPlace(name, columns, thread.anchor.key) },
    quiet: comments.lookupFailed === true || !hasKey,
    head: comments.canComment && (
        <div data-name="row-key" className="flex flex-wrap items-center gap-2 border-b px-3 py-2 text-xs text-muted-foreground">
          <span className="min-w-0 flex-1 break-words">
            {hasKey ? `Row key: ${key.map(id => titleOf(columns, id)).join(", ")}` : canWrite ? "This table has no row key yet. Comments need one to stay with their row." : ROW_KEY_MISSING_TEXT}
          </span>
          {canWrite && (
            <Button type="button" size="sm" variant="outline" className="h-7 px-2 text-xs" onClick={() => setDialog("choose")}>
              {hasKey ? "Change row key" : "Choose row key"}
            </Button>
          )}
        </div>
    ),
    notice: (
      <>
        {comments.lookupFailed === true && (
          <p role="status" data-name="rows-unavailable" className="flex flex-wrap items-center gap-2 border-b p-3 text-sm text-muted-foreground">
            <span className="min-w-0 flex-1">The comments of this table cannot be shown right now.</span>
            <Button type="button" size="sm" variant="outline" onClick={() => comments.refresh()}>
              Try again
            </Button>
          </p>
        )}
        {lost && (
          <p role="status" data-name="row-not-loaded" className="border-b p-3 text-sm text-muted-foreground">
            This row is not among the rows read so far. Scroll through the table, or sort or filter it, and try again.
          </p>
        )}
      </>
    ),
  };

  return (
    <>
      <ThreadList rows comments={comments} mode={mode} tabName={tabName} onShow={onShow} onShare={onShare} focusKey={focusKey + boxFocus} backToBox={backToBox} reveal={linked} />
      {dialog !== null && (
        <RowKeyDialog
          table={table}
          current={key}
          repeats={dialog === "repeats"}
          onSave={session.saveKey}
          onClose={() => setDialog(null)}
          onClosed={() => setBackToBox(n => n + 1)}
        />
      )}
    </>
  );
}

