import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ApiError } from "@/api/client";
import type { Workbook, WorkbookDoc } from "@/api/generated/model";
import { sheetsGetWorkbook, sheetsRestoreVersion, sheetsUpdateWorkbook } from "@/api/generated/sheets/sheets";

import { canRedo, canUndo, commit, createHistory, redo as redoHistory, undo as undoHistory } from "./docHistory";
import { sortFilterKey, tabByKey } from "./docOps";

/** Quiet time after the last change before the workbook is saved. */
export const AUTOSAVE_DEBOUNCE_MS = 1500;
/** Wait before a failed save is tried again (network or server trouble). */
export const RETRY_MS = 5000;

/** What the editor changes: the title and the document, which undo and redo cover together. */
export interface EditorDoc {
  name: string;
  doc: WorkbookDoc;
}

export type SaveStatus = "saved" | "dirty" | "saving" | "offline" | "conflict" | "readonly";

/** A local edit that lost a version conflict; kept in memory so it can be previewed or reapplied. */
export interface UnsavedCopy {
  id: number;
  at: Date;
  value: EditorDoc;
}

export interface WorkbookEditor {
  value: EditorDoc;
  /** The document the server holds, which is what a session reads sort and filters from. */
  saved: EditorDoc;
  version: number;
  status: SaveStatus;
  canUndo: boolean;
  canRedo: boolean;
  /** Replaces the document; `now` saves at once instead of after the debounce (sort and filters). */
  edit: (change: (current: EditorDoc) => EditorDoc, options?: { now?: boolean; coalesce?: string }) => void;
  undo: () => void;
  redo: () => void;
  reload: () => Promise<void>;
  restoreVersion: (version: number) => Promise<void>;
  unsavedCopies: UnsavedCopy[];
  applyCopy: (id: number) => void;
}

interface Options {
  ws: string;
  workbook: Workbook;
  canWrite: boolean;
  /** Called after every successful save or restore (the version list is stale then). */
  onSaved?: () => void;
}

const asValue = (workbook: Workbook): EditorDoc => ({ name: workbook.name, doc: workbook.doc });

function isNetworkTrouble(error: unknown): boolean {
  return !(error instanceof ApiError) || error.status >= 500 || error.status === 0;
}

/** What the server reads rows from in this value: its sort and filters. */
const keyOf = (value: EditorDoc) => sortFilterKey(tabByKey(value.doc, value.doc.active_tab ?? ""));

/**
 * The workbook's local state and how it reaches the server: one history for undo and redo, a debounced autosave
 * with a single request in flight, `If-Match` on every PUT, and the three ways a save can go wrong (a newer version
 * on the server, no permission, no network).
 */
export function useWorkbookEditor({ ws, workbook, canWrite, onSaved }: Options): WorkbookEditor {
  const id = workbook.id;
  const [history, setHistory] = useState(() => createHistory(asValue(workbook)));
  const [saved, setSaved] = useState(() => asValue(workbook));
  const [version, setVersion] = useState(workbook.version);
  const [status, setStatus] = useState<SaveStatus>(canWrite ? "saved" : "readonly");
  const [copies, setCopies] = useState<UnsavedCopy[]>([]);

  // The save loop reads these, not the render's values, so a change made while a PUT is in flight is not lost.
  const presentRef = useRef(history.present);
  const savedRef = useRef(saved);
  const versionRef = useRef(version);
  const statusRef = useRef<SaveStatus>(status);
  const writableRef = useRef(canWrite);
  const inFlight = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const copyId = useRef(0);
  const lastCoalesce = useRef<{ key: string; at: number } | null>(null);
  const onSavedRef = useRef(onSaved);
  useEffect(() => {
    onSavedRef.current = onSaved;
  }, [onSaved]);

  const setStatusBoth = useCallback((next: SaveStatus) => {
    statusRef.current = next;
    setStatus(next);
  }, []);

  const clearTimer = useCallback(() => {
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
  }, []);

  const adopt = useCallback((next: Workbook) => {
    const value = asValue(next);
    savedRef.current = value;
    versionRef.current = next.version;
    setSaved(value);
    setVersion(next.version);
  }, []);

  const flush = useCallback(async (): Promise<void> => {
    clearTimer();
    if (!writableRef.current || inFlight.current) return;
    const status = statusRef.current;
    if (status === "conflict" || status === "readonly") return;
    const sending = presentRef.current;
    if (sending === savedRef.current) {
      setStatusBoth("saved");
      return;
    }
    inFlight.current = true;
    setStatusBoth("saving");
    try {
      // Generated fetcher, called directly: the `If-Match` header is per request, not per hook (FE-DATA-2 exception).
      const response = await sheetsUpdateWorkbook(ws, id, { name: sending.name, doc: sending.doc }, { headers: { "If-Match": `"${versionRef.current}"` } });
      const next = response.data as Workbook;
      savedRef.current = sending;
      versionRef.current = next.version;
      setSaved(sending);
      setVersion(next.version);
      inFlight.current = false;
      onSavedRef.current?.();
      if (presentRef.current !== sending) {
        setStatusBoth("dirty");
        timer.current = setTimeout(() => void flush(), AUTOSAVE_DEBOUNCE_MS);
      } else {
        setStatusBoth("saved");
      }
    } catch (error) {
      inFlight.current = false;
      if (error instanceof ApiError && error.status === 409) {
        setStatusBoth("conflict");
      } else if (error instanceof ApiError && error.status === 403) {
        setStatusBoth("readonly");
        writableRef.current = false;
      } else if (isNetworkTrouble(error)) {
        setStatusBoth("offline");
        timer.current = setTimeout(() => void flush(), RETRY_MS);
      } else {
        // 4xx we cannot fix by trying again (validation): stop and show the same state as a lost connection.
        setStatusBoth("offline");
      }
    }
  }, [clearTimer, id, setStatusBoth, ws]);

  const schedule = useCallback(
    (now: boolean) => {
      if (!writableRef.current) return;
      const status = statusRef.current;
      if (status === "conflict" || status === "readonly") return;
      clearTimer();
      if (!inFlight.current) setStatusBoth("dirty");
      timer.current = setTimeout(() => void flush(), now ? 0 : AUTOSAVE_DEBOUNCE_MS);
    },
    [clearTimer, flush, setStatusBoth],
  );

  const edit = useCallback<WorkbookEditor["edit"]>(
    (change, options) => {
      if (!writableRef.current) return;
      const next = change(presentRef.current);
      if (next === presentRef.current) return;
      presentRef.current = next;
      // Typing a name is one undo step, not one per key: edits with the same key within a second share a step.
      const now = Date.now();
      const joins = options?.coalesce !== undefined && lastCoalesce.current?.key === options.coalesce && now - lastCoalesce.current.at < 1000;
      lastCoalesce.current = options?.coalesce === undefined ? null : { key: options.coalesce, at: now };
      setHistory(h => (joins ? { ...h, present: next } : commit(h, next)));
      schedule(options?.now === true);
    },
    [schedule],
  );

  const stepHistory = useCallback(
    (step: typeof undoHistory) => {
      if (!writableRef.current) return;
      const before = presentRef.current;
      const after = step(history);
      if (after.present === before) return;
      presentRef.current = after.present;
      setHistory(after);
      // Undoing a sort or filter changes what the server must read: save now, like making the change did.
      schedule(keyOf(before) !== keyOf(after.present));
    },
    [history, schedule],
  );

  const undo = useCallback(() => stepHistory(undoHistory), [stepHistory]);
  const redo = useCallback(() => stepHistory(redoHistory), [stepHistory]);

  const reload = useCallback(async () => {
    clearTimer();
    const lost = presentRef.current;
    const fresh = (await sheetsGetWorkbook(ws, id)).data as Workbook;
    if (lost !== savedRef.current) {
      copyId.current += 1;
      setCopies(list => [{ id: copyId.current, at: new Date(), value: lost }, ...list]);
    }
    adopt(fresh);
    const value = asValue(fresh);
    presentRef.current = value;
    setHistory(createHistory(value));
    setStatusBoth(writableRef.current ? "saved" : "readonly");
  }, [adopt, clearTimer, id, setStatusBoth, ws]);

  const restoreVersion = useCallback(
    async (target: number) => {
      if (!writableRef.current || statusRef.current !== "saved") return;
      const restored = (await sheetsRestoreVersion(ws, id, target)).data as Workbook;
      adopt(restored);
      const value = asValue(restored);
      presentRef.current = value;
      setHistory(h => commit(h, value));
      onSavedRef.current?.();
    },
    [adopt, id, ws],
  );

  const applyCopy = useCallback(
    (copy: number) => {
      const found = copies.find(c => c.id === copy);
      if (found === undefined) return;
      edit(() => found.value, { now: keyOf(found.value) !== keyOf(presentRef.current) });
    },
    [copies, edit],
  );

  useEffect(() => () => clearTimer(), [clearTimer]);

  // Permissions can arrive after the first render; a 403 from a PUT also turns writing off for good.
  useEffect(() => {
    writableRef.current = canWrite;
    if (!canWrite) setStatusBoth("readonly");
    else if (statusRef.current === "readonly") setStatusBoth("saved");
  }, [canWrite, setStatusBoth]);

  return useMemo(
    () => ({
      value: history.present,
      saved,
      version,
      status,
      canUndo: status !== "readonly" && canUndo(history),
      canRedo: status !== "readonly" && canRedo(history),
      edit,
      undo,
      redo,
      reload,
      restoreVersion,
      unsavedCopies: copies,
      applyCopy,
    }),
    [applyCopy, copies, edit, history, redo, reload, restoreVersion, saved, status, undo, version],
  );
}
