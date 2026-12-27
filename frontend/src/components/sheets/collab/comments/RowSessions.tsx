import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiError } from "@/api/client";
import { createRowCommentsClient, readRowKey, RowPeople, withSession, writeRowKey, type RowTable } from "./rowClient";
import { findRow, keyProblem, rowAnchor } from "./rowKey";
import { useRowState, type RowKeyState, type RowSession, type RowStore, type RowTarget, type TableOnScreen } from "./rowStore";
import { ROW_KEY_MISSING_TEXT, useComments } from "./useComments";

export interface RowSessionsProps {
  store: RowStore;
  ws: string;
  workbookId: string;
  canComment: boolean;
  /** The workbook revision on screen, sent with a new comment. */
  rev: () => number;
}

/** Reads the comments of every connected table that has been on screen. Draws nothing. */
export function RowSessions(props: RowSessionsProps) {
  const tables = useRowState(props.store, s => s.tables, {});
  const [seen, setSeen] = useState<readonly string[]>([]);
  const added = Object.keys(tables).filter(object => !seen.includes(object));
  if (added.length > 0) setSeen([...seen, ...added]);
  return seen.map(object => <Session key={object} {...props} object={object} />);
}

/** How long a linked comment waits for the first rows of its table. */
const ROWS_WAIT_MS = 10_000;

/** The sentence a refused row key shows. The server's own words never reach the screen. */
export function rowKeyErrorText(error: unknown): string {
  if (!(error instanceof ApiError)) return "The row key was not saved. Check your connection and try again.";
  if (error.code === "row_key_not_unique") return "Several rows have the same values in these columns. Choose columns that together name one row.";
  if (error.code === "source_forbidden") return "You cannot read this table's source.";
  if (error.code === "unsupported_engine") return "Comments on rows work on tables of a Trino source only.";
  if (error.status === 403) return "You cannot change this workbook.";
  if (error.status === 400) return "These columns cannot be a row key. Use whole numbers, text, dates or UUIDs that you do not see masked.";
  return "The row key was not saved. Try again.";
}

function Session({ store, ws, workbookId, object, canComment, rev }: RowSessionsProps & { object: string }) {
  const onScreen = useRowState<TableOnScreen | null>(store, s => s.tables[object] ?? null, null);
  // The last source the table had: replies and a text being written outlive the table's scrolling out of view.
  const [table, setTable] = useState(onScreen);
  if (onScreen !== null && onScreen !== table) setTable(onScreen);
  const changes = useRowState(store, s => s.changes, 0);
  const source = table?.source ?? null;
  const mounted = onScreen !== null;

  const at = useMemo<RowTable>(() => ({ ws, workbookId, object, session: () => source?.session() ?? null }), [ws, workbookId, object, source]);

  const [key, setKey] = useState<RowKeyState>({ status: "loading" });
  // Asked again with the comments: somebody may have chosen the key since.
  useEffect(() => {
    if (!mounted) return;
    let live = true;
    readRowKey({ ws, workbookId, object, session: () => null }).then(
      columns => live && setKey({ status: "ready", columns }),
      (e: unknown) => live && setKey(before => (e instanceof ApiError && e.status === 501 ? { status: "off" } : before.status === "ready" ? before : { status: "error" })),
    );
    return () => {
      live = false;
    };
  }, [ws, workbookId, object, changes, mounted]);

  const hasKey = key.status === "ready" && key.columns.length > 0;
  const client = useMemo(() => (hasKey && mounted ? createRowCommentsClient(at) : null), [hasKey, mounted, at]);
  // The client can go while the table is out of view; what was read stays, and answering a thread still works.
  const [lastClient, setLastClient] = useState(client);
  if (client !== null && client !== lastClient) setLastClient(client);
  const comments = useComments({ client: client ?? lastClient, canComment, layoutRev: changes, rev });
  const { create: createAt, refresh } = comments;

  const people = useMemo(() => new RowPeople(at), [at]);
  const columns = table?.columns;
  const create = useCallback(
    async (target: RowTarget, body: string, mentions: string[]) => {
      if (key.status !== "ready" || key.columns.length === 0) return ROW_KEY_MISSING_TEXT;
      const problem = keyProblem(key.columns, columns ?? [], target.values);
      if (problem !== null) return problem;
      return createAt(session => rowAnchor(object, session, key.columns, target.values), body, mentions, call => withSession(at, call));
    },
    [key, columns, createAt, object, at],
  );
  const saveKey = useCallback(
    async (chosen: string[]) => {
      try {
        const saved = await writeRowKey(at, chosen);
        setKey({ status: "ready", columns: saved });
        refresh();
        return null;
      } catch (e) {
        return rowKeyErrorText(e);
      }
    },
    [at, refresh],
  );
  const peopleForRow = useCallback(
    (target: RowTarget) => {
      if (key.status !== "ready" || key.columns.length === 0 || keyProblem(key.columns, columns ?? [], target.values) !== null) return null;
      return people.forAnchor(session => rowAnchor(object, session, key.columns, target.values));
    },
    [key, columns, people, object],
  );
  const peopleForThread = useCallback((thread: string) => people.forThread(thread), [people]);

  // A table without a key has no threads and nothing to wait for.
  // Once ready it stays so: with the first key the threads are read for the first time, and the pane, where the person is about to
  // write, must not go away for that moment.
  const answered = key.status === "ready" && (!hasKey || comments.status !== "loading");
  const [ready, setReady] = useState(answered);
  if (answered && !ready) setReady(true);
  const shown = ready && key.status === "ready" && (!hasKey || comments.status !== "unavailable") && (canComment || comments.openCount > 0 || comments.open.length > 0 || comments.lookupFailed === true);
  const session = useMemo<RowSession>(() => ({ object, key, comments, shown, create, saveKey, peopleForRow, peopleForThread }), [object, key, comments, shown, create, saveKey, peopleForRow, peopleForThread]);
  useEffect(() => store.putSession(session), [store, session]);

  // A `?comment=` link: once the threads of its table are read, the table and the row are shown.
  const linked = useRowState(store, s => (s.linked?.anchor.tab === object ? s.linked : null), null);
  const show = onScreen?.show;
  const linkDone = useRef<string | null>(null);
  useEffect(() => {
    if (linked === null || linkDone.current === linked.id || show === undefined || source === null || columns === undefined || !ready) return;
    const read = comments.open.find(t => t.id === linked.id) ?? linked;
    const done = (row: number | null) => {
      linkDone.current = linked.id;
      show(row);
    };
    /** The threads can be here before the first rows: then the row is looked for once those are read. */
    const look = (): boolean => {
      const row = findRow(read, columns, source);
      if (row === null && source.loadedRows()[Symbol.iterator]().next().done === true) return false;
      done(row);
      return true;
    };
    if (look()) return;
    const stop = source.subscribe(() => {
      if (linkDone.current !== linked.id && look()) stop();
    });
    // No rows at all, or none to be had: the table alone is shown.
    const timer = setTimeout(() => linkDone.current !== linked.id && done(null), ROWS_WAIT_MS);
    return () => {
      stop();
      clearTimeout(timer);
    };
  }, [linked, show, source, columns, ready, comments.open]);
  return null;
}
