import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ApiError } from "@/api/client";
import type { TabObjects, Workbook, WorkbookDoc } from "@/api/generated/model";
import { sheetsGetWorkbook, sheetsRestoreVersion, sheetsUpdateWorkbook } from "@/api/generated/sheets/sheets";
import { errorText } from "@/lib/errorText";
import { OPEN_GATE, type LeaseGate } from "../collab/gate";
import { mergeDoc } from "../collab/mergeDoc";
import { describeConflicts } from "../collab/mergeNotice";
import { appliedOf, leaseCode } from "../collab/leaseErrors";

import { canRedo, canUndo, commit, createHistory, redo as redoHistory, undo as undoHistory, type Tops } from "./docHistory";
import { replayDoc } from "./replayDoc";
import { sortFilterKey, tabByKey } from "./docOps";
import { toSchema2, setObjects, withObjects, withObjectsOver, type SchemaMove } from "./objects";
import { asStored, asViewed, hostKey, readViewedTab, writeViewedTab } from "./viewedTab";
import type { CellOp } from "../grid/sheet/types";
import { sameDocument, toOps, UnmappedDocEdit } from "../coedit/docOps";

/** Quiet time after the last change before the workbook is saved. */
export const AUTOSAVE_DEBOUNCE_MS = 1500;
/** Wait before a failed save is tried again (network or server trouble). */
export const RETRY_MS = 5000;
/** Edited together: how long `flushNow` waits for document changes that are still on their way. */
export const DOC_OPS_WAIT_MS = 5000;
/** Edited together: how often a name save is tried again after others' writes got in between, before it stops. */
const NAME_TRIES = 5;

/** What the editor changes: the title and the document, which undo and redo cover together. */
export interface EditorDoc {
  name: string;
  doc: WorkbookDoc;
}

export type SaveStatus = "saved" | "dirty" | "saving" | "offline" | "too_large" | "conflict" | "readonly" | "locked";

/** The save was not sent: somebody else has control of the workbook. The change stays in the editor and goes out when control is back. */
class LeaseRefused extends Error {}

/** A local edit that lost a version conflict; kept in memory so it can be previewed or reapplied. */
export interface UnsavedCopy {
  id: number;
  at: Date;
  value: EditorDoc;
  /** The document `value` was made from (what the server held when this tab last read or saved it): the base of the merge. */
  base: EditorDoc;
}

/**
 * Edited together: document changes go through the sheet's op queue; only the name saves with PUT, over the document
 * the server holds. No save ever sends the document on the screen.
 */
export interface WorkbookEditorCoedit {
  active: () => boolean;
  onDocOps: (ops: CellOp[]) => Promise<unknown>;
}

export interface SaveRejection {
  field: string | null;
  message: string;
  /** The document that was sent: `field` indexes into it, not into whatever the document is by the time the answer arrives. */
  sent: EditorDoc;
}

export interface WorkbookEditor {
  /** The document with the sheet this person has open as its `active_tab`; the workbook's own is what a save sends. */
  value: EditorDoc;
  /** The document the server holds, which is what a session reads sort and filters from. */
  saved: EditorDoc;
  version: number;
  status: SaveStatus;
  /** The last save the server refused as invalid (400): its `details.field` path and its sentence; cleared by the next successful save; the screen drops it when the column it names is edited or removed. */
  rejection: SaveRejection | null;
  canUndo: boolean;
  canRedo: boolean;
  /** Replaces the document; `now` saves at once instead of after the debounce (sort and filters). */
  edit: (change: (current: EditorDoc) => EditorDoc, options?: { now?: boolean; coalesce?: string; replace?: boolean | ((before: EditorDoc, after: EditorDoc) => boolean) }) => void;
  /** Opens a sheet for this person. Not an edit: nothing is saved or undone, and nobody loses control of the workbook. */
  look: (tab: string) => void;
  undo: () => void;
  redo: () => void;
  reload: () => Promise<void>;
  /** The workbook revision the next save sends, from the last `ETag`; null when unknown. Cell ops share this revision. */
  currentRev: () => number | null;
  /** `layout_rev` and `doc_rev` of the workbook this editor last read or wrote (0 when the server sends none). */
  shownRevs: () => { layout_rev: number; doc_rev: number };
  /** A cell-ops reply moved the workbook revision (our own write): the next document save must send the new one. */
  adoptRev: (rev: number) => void;
  /**
   * An object op's reply: the full object list of each sheet it changed, at `rev`. It goes into the document, the saved one, a
   * save that waits its turn and every undo step, so no later save or undo sends the old list. An older `rev` is ignored.
   */
  adoptObjects: (rev: number, changed: readonly TabObjects[]) => void;
  /** The document as it stands this moment, also before React has drawn the last change. */
  docNow: () => WorkbookDoc;
  /** An undo or redo step kept outside this editor (a sheet's own undo stack), from `from` to `to`, made on the document as it is now. */
  replay: (from: EditorDoc, to: EditorDoc) => EditorDoc;
  /** The newest step Undo would take back and the first Redo would bring back, for a screen that has other undo stacks too. */
  tops: () => Tops;
  /**
   * A cell-ops request lost a version conflict: someone else wrote the workbook. The document save must not take their
   * revision (that would overwrite their document with ours), so the workbook goes to the conflict state and Reload re-reads
   * the document and the token together.
   */
  noteConflict: (currentVersion?: number) => void;
  /** Re-reads the workbook's ETag from the server when none is known. A newer token set by a write in the meantime is kept. */
  refreshRev: () => Promise<number | null>;
  /** Runs one write to the workbook at a time (a document save or a cell-ops request), in the order asked, so none sends a token another is about to move. */
  exclusive: <T>(write: () => Promise<T>) => Promise<T>;
  restoreVersion: (version: number) => Promise<void>;
  /** Saves now what is unsaved; true when the server holds the document as it stands. Waits for a save in flight. */
  flushNow: () => Promise<boolean>;
  unsavedCopies: UnsavedCopy[];
  applyCopy: (id: number) => void;
  /** What the last `applyCopy` could not merge cleanly, one plain sentence each; empty when all of it merged. */
  mergeNotice: string[];
  dismissMergeNotice: () => void;
}

interface Options {
  ws: string;
  workbook: Workbook;
  canWrite: boolean;
  /**
   * The `ETag` the workbook was loaded with. `If-Match` is this, never `version`: the server's token is its own
   * revision, which a coalesced save moves while `version` stays. Without one, the first save fetches it.
   */
  etag?: string | null;
  /** Called after every successful save or restore (the version list is stale then). */
  onSaved?: () => void;
  /** The edit lease (spec §4): asked before a write, and its headers go with the write. Without one nothing changes. */
  gate?: LeaseGate;
  /** The sheet (or the object on one) a link asks to open first. */
  openTab?: string | null;
  /** Edited together: document changes become ops; the editor keeps no document undo steps. */
  coedit?: WorkbookEditorCoedit;
  /** Edited together: the revision from the live stream, newer than this tab's own ETag after a colleague's write. */
  streamRev?: () => number | null;
}

const asValue = (workbook: Workbook): EditorDoc => ({ name: workbook.name, doc: workbook.doc });

function isNetworkTrouble(error: unknown): boolean {
  return !(error instanceof ApiError) || error.status >= 500 || error.status === 0;
}

/** A 400 from a save: the server's sentence and the `details.field` path it blames (`tabs[0].calculated[1].formula`). */
function rejectionOf(error: ApiError, sent: EditorDoc): SaveRejection {
  const field = (error.body as { details?: { field?: unknown } | null } | undefined)?.details?.field;
  return { field: typeof field === "string" ? field : null, message: errorText(error), sent };
}

/** A restore whose If-Match met a newer revision: the document was read again, never restored over. */
export const RESTORE_CHANGED_TEXT = "The workbook changed a moment ago. Check it and restore again.";

/** The revision a 409 reports in `details.current_version`, as an `If-Match` value. */
function currentTagOf(body: unknown): string | null {
  const details = (body as { details?: { current_version?: unknown } } | undefined)?.details;
  const v = details?.current_version;
  if (typeof v === "number") return `"${v}"`;
  return typeof v === "string" && v !== "" ? (v.startsWith('"') ? v : `"${v}"`) : null;
}

/** What the server reads rows from in this value, on the sheet that is open: its sort and filters. */
const keyOf = (value: EditorDoc, viewed: string) => sortFilterKey(tabByKey(value.doc, hostKey(value.doc, viewed) ?? ""));

/** The sheet to open first: the one the link asks for, else the one this person looked at last, else the workbook's own. Always one that is there. */
function firstTab({ id, doc }: Workbook, asked: string | null): string {
  for (const key of [asked, readViewedTab(id), doc.active_tab]) {
    const host = key == null ? null : hostKey(doc, key);
    if (host !== null) return host;
  }
  return doc.tabs?.[0]?.key ?? "";
}

const viewedValue = (value: EditorDoc, viewed: string): EditorDoc => {
  const doc = asViewed(value.doc, viewed);
  return doc === value.doc ? value : { ...value, doc };
};

/**
 * The workbook's local state and how it reaches the server: one history for undo and redo, a debounced autosave
 * with a single request in flight, `If-Match` on every PUT, and the three ways a save can go wrong (a newer version
 * on the server, no permission, no network).
 */
export function useWorkbookEditor({ ws, workbook, canWrite, etag, onSaved, gate = OPEN_GATE, openTab = null, coedit, streamRev }: Options): WorkbookEditor {
  const id = workbook.id;
  const [history, setHistory] = useState(() => createHistory(asValue(workbook)));
  // The same value, not an equal one: a reload before the first change would else keep an "unsaved copy" of nothing.
  const [saved, setSaved] = useState(history.present);
  const [version, setVersion] = useState(workbook.version);
  const [status, setStatus] = useState<SaveStatus>(canWrite ? "saved" : "readonly");
  // A 403 from a PUT: the server says no, whatever the permission list said.
  const [refused, setRefused] = useState(false);
  const [rejection, setRejection] = useState<SaveRejection | null>(null);
  const [copies, setCopies] = useState<UnsavedCopy[]>([]);

  // The sheet this person has open. The documents below keep the workbook's own `active_tab`; only what goes to the screen has this one.
  const [viewed, setViewed] = useState(() => firstTab(workbook, openTab));
  const viewedRef = useRef(viewed);
  /** The sheet that was open when a value was left by a change or an undo: undoing that change can lead back to it. */
  const leftAt = useRef(new WeakMap<EditorDoc, string>());

  // The save loop reads these, not the render's values, so a change made while a PUT is in flight is not lost.
  const presentRef = useRef(history.present);
  const savedRef = useRef(saved);
  const versionRef = useRef(version);
  const revsRef = useRef({ layout_rev: workbook.layout_rev ?? 0, doc_rev: workbook.doc_rev ?? 0 });
  // The concurrency token the next PUT sends; null means "unknown, fetch it first".
  const etagRef = useRef<string | null>(etag ?? null);
  // The revision a 409 reported, kept for when the next GET carries no ETag.
  const conflictTagRef = useRef<string | null>(null);
  // An edit asked to save at once whose request is still waiting behind a save in flight.
  const saveNowRef = useRef(false);
  const statusRef = useRef<SaveStatus>(status);
  const writableRef = useRef(canWrite);
  const inFlight = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const copyId = useRef(0);
  const lastCoalesce = useRef<{ key: string; at: number } | null>(null);
  // The save timers call through this ref, so `flush` can re-arm itself without referring to itself.
  const flushRef = useRef<() => Promise<void>>(async () => {});
  // A document op answered with `reload`: read the server's document again (assigned after `reload` is built).
  const reloadRef = useRef<() => Promise<void>>(async () => {});
  // The tail of the write queue: a document save and a cell-ops request both move the ETag, so they take turns.
  const writeTail = useRef<Promise<unknown>>(Promise.resolve());
  // Counts every change of the token by a write, so a slower read of the token can tell it was overtaken.
  const tokenEpoch = useRef(0);
  // The save on its way, or waiting its turn. Its document can still take an object op's answer until it is sent.
  const sendingRef = useRef<EditorDoc | null>(null);
  // The newest object list of each sheet an op answered, and the revision the whole document was last read at.
  const objectsRef = useRef(new Map<string, { rev: number; objects: TabObjects["objects"] }>());
  const objectsFloor = useRef(0);
  const schemaMove = useRef<SchemaMove | null>(null);
  // Edited together: document changes that are not answered yet, and a promise that ends when they all are.
  const docPending = useRef(0);
  const [docWaiting, setDocWaiting] = useState(0);
  const docTail = useRef<Promise<unknown>>(Promise.resolve());
  const nameTries = useRef(0);
  const gateRef = useRef(gate);
  useEffect(() => {
    gateRef.current = gate;
  });
  const streamRevRef = useRef(streamRev);
  streamRevRef.current = streamRev;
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

  /** Changes the document everywhere it is held; a value held in two places stays one value, so "nothing to save" stays true. */
  const patchEvery = useCallback((change: (doc: WorkbookDoc) => WorkbookDoc) => {
    const done = new Map<EditorDoc, EditorDoc>();
    const patch = (value: EditorDoc): EditorDoc => {
      const known = done.get(value);
      if (known !== undefined) return known;
      const doc = change(value.doc);
      const next = doc === value.doc ? value : { ...value, doc };
      const at = leftAt.current.get(value);
      if (at !== undefined) leftAt.current.set(next, at);
      done.set(value, next);
      return next;
    };
    presentRef.current = patch(presentRef.current);
    savedRef.current = patch(savedRef.current);
    if (sendingRef.current !== null) sendingRef.current = patch(sendingRef.current);
    setSaved(patch);
    setHistory(h => ({ ...h, past: h.past.map(patch), present: patch(h.present), future: h.future.map(patch) }));
  }, []);

  const adopt = useCallback((next: Workbook) => {
    const value = asValue(next);
    if (savedRef.current.doc.schema === 1 && value.doc.schema === 2) schemaMove.current = { before: savedRef.current.doc, after: value.doc, hosts: new Map() };
    objectsRef.current.clear();
    objectsFloor.current = Number.parseInt((etagRef.current ?? "").replace(/[^0-9]/g, ""), 10) || 0;
    savedRef.current = value;
    versionRef.current = next.version;
    revsRef.current = { layout_rev: next.layout_rev ?? revsRef.current.layout_rev, doc_rev: next.doc_rev ?? revsRef.current.doc_rev };
    setSaved(value);
    setVersion(next.version);
    return value;
  }, []);

  /** The workbook's current ETag, read with a GET; a server that sends none leaves the version as the token. */
  const fetchEtag = useCallback(async (): Promise<string> => {
    const response = await sheetsGetWorkbook(ws, id);
    const fresh = response.data as Workbook;
    return response.headers?.get("etag") ?? conflictTagRef.current ?? `"${fresh.version}"`;
  }, [id, ws]);

  const exclusive = useCallback(<T,>(write: () => Promise<T>): Promise<T> => {
    const run = writeTail.current.then(write, write);
    writeTail.current = run.catch(() => undefined);
    return run;
  }, []);

  const flush = useCallback(async (): Promise<void> => {
    clearTimer();
    if (!writableRef.current || inFlight.current) return;
    const status = statusRef.current;
    if (status === "conflict" || status === "readonly") return;
    let sending = presentRef.current;
    const together = coedit?.active() === true;
    if (together ? sending.name === savedRef.current.name : sending === savedRef.current) {
      setStatusBoth("saved");
      return;
    }
    inFlight.current = true;
    sendingRef.current = sending;
    saveNowRef.current = false;
    setStatusBoth("saving");
    try {
      // Control first, outside the write queue: getting it may load the latest revision, which takes a turn of its own.
      if (!(await gateRef.current.ensure())) throw new LeaseRefused();
      // The token is read inside the turn: a cell-ops request ahead of this one may have moved it.
      const response = await exclusive(async () => {
        if (together) {
          // The name over the server's own document, read in this turn: the server takes no other change from a save,
          // and the screen's document may hold changes it has not answered or has refused.
          const got = await sheetsGetWorkbook(ws, id);
          const stored = got.data as Workbook;
          sending = { name: (sendingRef.current ?? sending).name, doc: stored.doc };
          const tag = got.headers?.get("etag") ?? `"${stored.version}"`;
          const sent = await sheetsUpdateWorkbook(ws, id, sending, { headers: { "If-Match": tag, ...gateRef.current.headers(sending) } });
          etagRef.current = sent.headers?.get("etag") ?? null;
          tokenEpoch.current += 1;
          return sent;
        }
        const tag = etagRef.current ?? (await fetchEtag());
        // An object op answered while this save waited: it goes out with the new objects.
        sending = sendingRef.current ?? sending;
        // Generated fetcher, called directly: the `If-Match` header is per request, not per hook (FE-DATA-2 exception).
        const sent = await sheetsUpdateWorkbook(ws, id, { name: sending.name, doc: sending.doc }, { headers: { "If-Match": tag, ...gateRef.current.headers(sending) } });
        etagRef.current = sent.headers?.get("etag") ?? null;
        tokenEpoch.current += 1;
        return sent;
      });
      gateRef.current.settle(sending);
      const next = response.data as Workbook;
      sendingRef.current = null;
      if (together) {
        nameTries.current = 0;
        inFlight.current = false;
        const typed = presentRef.current.name;
        if (docPending.current === 0) {
          // Nothing of mine is out: the server's document is the one to show.
          const value = adopt({ ...next, name: sending.name, doc: next.doc ?? sending.doc });
          presentRef.current = typed === value.name ? value : { ...value, name: typed };
          setHistory(createHistory(presentRef.current));
        } else {
          // My changes are still on their way: the screen keeps them, and what it has read of the document stays as it was.
          savedRef.current = { ...savedRef.current, name: sending.name };
          versionRef.current = next.version;
          setSaved(savedRef.current);
          setVersion(next.version);
        }
        onSavedRef.current?.();
        if (typed !== sending.name) {
          setStatusBoth("dirty");
          timer.current = setTimeout(() => void flushRef.current(), AUTOSAVE_DEBOUNCE_MS);
        } else setStatusBoth("saved");
        setRejection(null);
        return;
      }
      if (sending.doc.schema === 1 && next.doc?.schema === 2) {
        // The server moved the workbook to schema 2 with this save: its document replaces what was sent, and everything else held
        // here (what was typed meanwhile, the undo steps) follows to the same host sheets.
        const sent = sending.doc;
        const move: SchemaMove = { before: sent, after: next.doc, hosts: new Map() };
        schemaMove.current = move;
        sendingRef.current = sending;
        patchEvery(doc => (doc === sent ? next.doc : toSchema2(doc, move)));
        sending = sendingRef.current;
        sendingRef.current = null;
      }
      savedRef.current = sending;
      versionRef.current = next.version;
      revsRef.current = { layout_rev: next.layout_rev ?? revsRef.current.layout_rev, doc_rev: next.doc_rev ?? revsRef.current.doc_rev };
      setSaved(sending);
      setVersion(next.version);
      inFlight.current = false;
      onSavedRef.current?.();
      if (presentRef.current !== sending) {
        setStatusBoth("dirty");
        timer.current = setTimeout(() => void flushRef.current(), saveNowRef.current ? 0 : AUTOSAVE_DEBOUNCE_MS);
      } else {
        setStatusBoth("saved");
      }
      setRejection(null);
    } catch (error) {
      inFlight.current = false;
      sendingRef.current = null;
      const lease = leaseCode(error);
      // A network failure or a 5xx is retried with the same write id; anything else is a different attempt next time.
      if (!isNetworkTrouble(error)) gateRef.current.settle(sending);
      if (error instanceof LeaseRefused) {
        // Typing stays; the save goes out when control is back (`flushNow`) or the next edit asks again.
        setStatusBoth("locked");
      } else if (lease !== null && error instanceof ApiError) {
        gateRef.current.refused(lease, error.body);
        setStatusBoth("locked");
      } else if (together && error instanceof ApiError && error.status === 409) {
        // Someone wrote between the read and the save: read again. A name has nothing to lose by it.
        nameTries.current += 1;
        if (nameTries.current < NAME_TRIES) {
          setStatusBoth("dirty");
          timer.current = setTimeout(() => void flushRef.current(), AUTOSAVE_DEBOUNCE_MS);
        } else {
          nameTries.current = 0;
          setStatusBoth("offline");
        }
      } else if (error instanceof ApiError && error.status === 409 && appliedOf(error.body)) {
        // The answer to this very write was lost and it is retried: the server says it already landed (`details.applied`).
        // Not a conflict: take its revision as the token and go on as after a save.
        etagRef.current = currentTagOf(error.body);
        tokenEpoch.current += 1;
        savedRef.current = sending;
        setSaved(sending);
        onSavedRef.current?.();
        if (presentRef.current !== sending) {
          setStatusBoth("dirty");
          timer.current = setTimeout(() => void flushRef.current(), saveNowRef.current ? 0 : AUTOSAVE_DEBOUNCE_MS);
        } else setStatusBoth("saved");
        setRejection(null);
      } else if (error instanceof ApiError && error.status === 409) {
        conflictTagRef.current = currentTagOf(error.body);
        setStatusBoth("conflict");
      } else if (error instanceof ApiError && error.status === 403) {
        setStatusBoth("readonly");
        setRefused(true);
        writableRef.current = false;
      } else if (error instanceof ApiError && error.status === 413) {
        // Resending the same body cannot succeed: no retry timer; the next edit tries again.
        setStatusBoth("too_large");
      } else if (isNetworkTrouble(error)) {
        setStatusBoth("offline");
        timer.current = setTimeout(() => void flushRef.current(), RETRY_MS);
      } else {
        // 4xx we cannot fix by trying again (validation): stop and show the same state as a lost connection.
        if (error instanceof ApiError && error.status === 400) setRejection(rejectionOf(error, sending));
        setStatusBoth("offline");
      }
    }
  }, [adopt, clearTimer, coedit, exclusive, fetchEtag, id, patchEvery, setStatusBoth, ws]);

  useEffect(() => {
    flushRef.current = flush;
  }, [flush]);

  const flushNow = useCallback(async (): Promise<boolean> => {
    const together = coedit?.active() === true;
    const unsaved = () => (together ? presentRef.current.name !== savedRef.current.name : presentRef.current !== savedRef.current);
    if (together && docPending.current > 0) {
      // A change that cannot get through (offline) is not waited for without end.
      await Promise.race([docTail.current, new Promise<void>(resolve => setTimeout(resolve, DOC_OPS_WAIT_MS))]);
      if (docPending.current > 0) return false;
    }
    for (let round = 0; round < 4; round++) {
      if (inFlight.current) {
        await writeTail.current;
        await new Promise<void>(resolve => setTimeout(resolve, 0));
        continue;
      }
      if (!unsaved()) return true;
      if (statusRef.current === "conflict" || statusRef.current === "readonly") return false;
      await flushRef.current();
      const after = statusRef.current as SaveStatus;
      if (after === "locked" || after === "offline" || after === "too_large" || after === "conflict") return false;
    }
    return !inFlight.current && !unsaved();
  }, [coedit]);

  const schedule = useCallback(
    (now: boolean) => {
      if (!writableRef.current) return;
      const status = statusRef.current;
      if (status === "conflict" || status === "readonly") return;
      clearTimer();
      if (now) saveNowRef.current = true;
      if (!inFlight.current) setStatusBoth("dirty");
      timer.current = setTimeout(() => void flushRef.current(), now ? 0 : AUTOSAVE_DEBOUNCE_MS);
    },
    [clearTimer, setStatusBoth],
  );

  const look = useCallback(
    (tab: string) => {
      viewedRef.current = tab;
      setViewed(tab);
      writeViewedTab(id, tab);
    },
    [id],
  );

  const edit = useCallback<WorkbookEditor["edit"]>(
    (change, options) => {
      if (!writableRef.current) return;
      const present = presentRef.current;
      const before = viewedValue(present, viewedRef.current);
      const changed = change(before);
      if (changed === before) return;
      const doc = asStored(changed.doc, before.doc, present.doc.active_tab);
      const next = doc === changed.doc ? changed : { ...changed, doc };
      const together = coedit?.active() === true;
      if (together && !sameDocument(before.doc, next.doc)) {
        // Every document change is ops; an unmapped one throws instead of coming through as a silent PUT.
        const ops = toOps(before.doc, next.doc);
        if (ops.length === 0) throw new UnmappedDocEdit("The document change maps to no op");
        // The screen shows the change at once; the answer (or an error) reads the server's document again.
        presentRef.current = next;
        leftAt.current.set(present, viewedRef.current);
        const goes = changed.doc.active_tab;
        if (goes !== undefined && goes !== before.doc.active_tab) look(goes);
        setHistory(h => ({ ...h, present: next, future: [], futureAt: [] }));
        docPending.current += 1;
        setDocWaiting(docPending.current);
        const settle = () => {
          docPending.current -= 1;
          setDocWaiting(docPending.current);
        };
        const answered = Promise.resolve(coedit!.onDocOps(ops))
          .then(
            reply => (typeof reply === "object" && reply !== null && (reply as { reload?: boolean }).reload === true ? reloadRef.current() : undefined),
            // Refused or refused offline: the server's copy is what is there; put the screen back to it.
            () => reloadRef.current(),
          )
          // The change is counted as out until the screen has the server's answer to it.
          .finally(settle);
        docTail.current = Promise.all([docTail.current, answered]);
        if (next.name !== present.name) schedule(options?.now === true);
        return;
      }
      presentRef.current = next;
      leftAt.current.set(present, viewedRef.current);
      const goes = changed.doc.active_tab;
      if (goes !== undefined && goes !== before.doc.active_tab) look(goes);
      // Typing a name is one undo step, not one per key: edits with the same key within a second share a step.
      const now = Date.now();
      // `replace`: another undo stack owns this step (the sheet tab's mixed stack), so the document's own history only follows it
      // and never holds it twice; true, or a callback that sees the change and says so.
      const replaces = typeof options?.replace === "function" ? options.replace(before, changed) : options?.replace === true;
      const joins =
        together ||
        replaces ||
        (options?.coalesce !== undefined && lastCoalesce.current?.key === options.coalesce && now - lastCoalesce.current.at < 1000);
      lastCoalesce.current = options?.coalesce === undefined ? null : { key: options.coalesce, at: now };
      setHistory(h => (joins ? (together ? { ...h, present: next, future: [], futureAt: [] } : { ...h, present: next }) : commit(h, next)));
      schedule(options?.now === true);
    },
    [coedit, look, schedule],
  );

  const stepHistory = useCallback(
    (step: typeof undoHistory) => {
      // Edited together, a document step is undone by its op (the sheet's stack): a step kept from before would be a document save.
      if (!writableRef.current || coedit?.active() === true) return;
      const before = presentRef.current;
      const after = step(history);
      if (after.present === before) return;
      presentRef.current = after.present;
      setHistory(after);
      const open = viewedRef.current;
      leftAt.current.set(before, open);
      // The open sheet stays open. One the step brings back is shown, and one it takes away leads to the sheet that was open before it.
      const { doc } = after.present;
      const back = (doc.tabs ?? []).some(t => tabByKey(before.doc, t.key) === undefined);
      const was = leftAt.current.get(after.present) ?? doc.active_tab ?? "";
      const to = !back && hostKey(doc, open) !== null ? open : (hostKey(doc, was) ?? doc.active_tab);
      if (to !== undefined && to !== open) look(to);
      // Undoing a sort or filter changes what the server must read: save now, like making the change did.
      schedule(keyOf(before, open) !== keyOf(after.present, viewedRef.current));
    },
    [coedit, history, look, schedule],
  );

  const docNow = useCallback(() => asViewed(presentRef.current.doc, viewedRef.current), []);
  const shownRevs = useCallback(() => revsRef.current, []);
  const currentRev = useCallback((): number | null => {
    const n = Number.parseInt((etagRef.current ?? "").replace(/[^0-9]/g, ""), 10);
    return Number.isFinite(n) ? n : null;
  }, []);
  // Monotonic: a late or garbled report never moves the token back or to nothing.
  const adoptRev = useCallback((rev: number) => {
    if (typeof rev !== "number" || !Number.isFinite(rev)) return;
    const known = Number.parseInt((etagRef.current ?? "").replace(/[^0-9]/g, ""), 10);
    if (Number.isFinite(known) && rev <= known) return;
    etagRef.current = `"${rev}"`;
    tokenEpoch.current += 1;
  }, []);
  const adoptObjects = useCallback(
    (rev: number, changed: readonly TabObjects[]) => {
      const fresh = changed.filter(c => rev >= (objectsRef.current.get(c.tab)?.rev ?? objectsFloor.current));
      if (fresh.length === 0) return;
      for (const c of fresh) objectsRef.current.set(c.tab, { rev, objects: c.objects });
      // Not over what was removed, brought back or renamed here and is not saved, or is one undo away.
      const held = savedRef.current.doc;
      patchEvery(doc => (doc === held ? withObjects(doc, fresh) : withObjectsOver(doc, held, fresh)));
    },
    [patchEvery],
  );
  const replay = useCallback((from: EditorDoc, to: EditorDoc): EditorDoc => {
    const now = viewedValue(presentRef.current, viewedRef.current);
    const move = now.doc.schema === 2 ? schemaMove.current : null;
    const follow = (doc: WorkbookDoc) => (move === null ? doc : toSchema2(doc, move));
    const target = follow(to.doc);
    // A sheet that is gone now comes back with the objects it had last, not those of when the step was kept.
    const tabs = (target.tabs ?? []).map(tab => {
      const last = now.doc.tabs?.some(t => t.key === tab.key) === true ? undefined : objectsRef.current.get(tab.key)?.objects;
      return last === undefined ? tab : setObjects(tab, last);
    });
    return { name: from.name === to.name ? now.name : to.name, doc: replayDoc(now.doc, follow(from.doc), { ...target, tabs }) };
  }, []);
  const historyRef = useRef(history);
  useEffect(() => {
    historyRef.current = history;
  });
  const tops = useCallback((): Tops => (coedit?.active() === true ? {} : { undo: historyRef.current.pastAt.at(-1), redo: historyRef.current.futureAt[0] }), [coedit]);
  const noteConflict = useCallback(
    (currentVersion?: number) => {
      if (!writableRef.current) return;
      if (typeof currentVersion === "number" && Number.isFinite(currentVersion)) conflictTagRef.current = `"${currentVersion}"`;
      clearTimer();
      setStatusBoth("conflict");
    },
    [clearTimer, setStatusBoth],
  );
  const refreshRev = useCallback(async (): Promise<number | null> => {
    const epoch = tokenEpoch.current;
    const tag = await fetchEtag();
    // A write finished while this read was out: its token is newer than what was read.
    if (tokenEpoch.current === epoch) etagRef.current = tag;
    return currentRev();
  }, [currentRev, fetchEtag]);

  const undo = useCallback(() => stepHistory(undoHistory), [stepHistory]);
  const redo = useCallback(() => stepHistory(redoHistory), [stepHistory]);

  const reload = useCallback(async () => {
    clearTimer();
    // One response carries the document and its token, read in the write queue's turn so no write lands between them and us.
    const fresh = await exclusive(async () => {
      const got = await sheetsGetWorkbook(ws, id);
      etagRef.current = got.headers?.get("etag") ?? conflictTagRef.current ?? `"${(got.data as Workbook).version}"`;
      tokenEpoch.current += 1;
      return got.data as Workbook;
    });
    // What was done while it was on its way counts too: a change that is not saved goes to the copies.
    clearTimer();
    const lost = presentRef.current;
    const base = savedRef.current;
    if (coedit?.active() !== true && lost !== base) {
      copyId.current += 1;
      setCopies(list => [{ id: copyId.current, at: new Date(), value: lost, base }, ...list]);
    }
    const value = adopt(fresh);
    // Edited together, a name that is typed and not saved yet stays: the read is for others' changes, not instead of mine.
    const keepName = coedit?.active() === true && writableRef.current && lost.name !== base.name && lost.name !== value.name;
    presentRef.current = keepName ? { ...value, name: lost.name } : value;
    setHistory(createHistory(presentRef.current));
    setStatusBoth(writableRef.current ? "saved" : "readonly");
    if (keepName) schedule(false);
  }, [adopt, clearTimer, coedit, exclusive, id, schedule, setStatusBoth, ws]);

  useEffect(() => {
    reloadRef.current = reload;
  }, [reload]);

  const restoreVersion = useCallback(
    async (target: number) => {
      if (!writableRef.current || statusRef.current !== "saved") return;
      const typedBefore = presentRef.current;
      const baseBefore = savedRef.current;
      const gate = gateRef.current;
      if (!(await gate.ensure())) throw new ApiError(409, gate.refusal() ?? "Someone else is editing this workbook.", "edit_locked");
      const together = coedit?.active() === true;
      // One logical write: the same owner object for its headers.
      const owner = {};
      let response;
      try {
        response = await exclusive(async () => {
          const streamed = together ? (streamRevRef.current?.() ?? null) : null;
          const tag = streamed != null && streamed > 0 ? `"${streamed}"` : (etagRef.current ?? (await fetchEtag()));
          return sheetsRestoreVersion(ws, id, target, { headers: { "If-Match": tag, ...gate.headers(owner) } });
        });
      } catch (error) {
        const lease = leaseCode(error);
        if (lease !== null && error instanceof ApiError) gate.refused(lease, error.body);
        if (!isNetworkTrouble(error)) gate.settle(owner);
        if (together && error instanceof ApiError && error.status === 409 && error.code === "version_conflict") {
          // Read the workbook again so the screen shows what is there now; the restore goes over nothing.
          try {
            await reload();
          } catch {
            // The reader still gets the sentence; the next read brings the stored document.
          }
          throw new ApiError(409, RESTORE_CHANGED_TEXT, "version_conflict", error.body, error.requestId);
        }
        throw error;
      }
      gate.settle(owner);
      const restored = response.data as Workbook;
      // The restore reply may not carry an ETag yet: ask for one, or the next save would send a stale token.
      etagRef.current = response.headers?.get("etag") ?? (await fetchEtag());
      // Anything typed while the request was out would be overwritten; keep it where "Unsaved copy" can bring it back.
      if (presentRef.current !== typedBefore) {
        const lost = presentRef.current;
        copyId.current += 1;
        setCopies(list => [{ id: copyId.current, at: new Date(), value: lost, base: baseBefore }, ...list]);
      }
      const value = adopt(restored);
      clearTimer();
      // The undo steps follow the restored document: to its schema, and to the objects of the sheets it has.
      const objects = (value.doc.tabs ?? []).map((t): TabObjects => ({ tab: t.key, objects: t.objects ?? [] }));
      if (value.doc.schema === 2) patchEvery(doc => (doc === value.doc ? doc : withObjects(schemaMove.current === null ? doc : toSchema2(doc, schemaMove.current), objects)));
      presentRef.current = value;
      // A version from before the move, on a server that keeps schema 1: the later steps cannot be saved any more.
      setHistory(h => (h.present.doc.schema === value.doc.schema ? commit(h, value) : createHistory(value)));
      setStatusBoth("saved");
      onSavedRef.current?.();
    },
    [adopt, clearTimer, coedit, exclusive, fetchEtag, id, patchEvery, reload, setStatusBoth, ws],
  );

  const [mergeNotice, setMergeNotice] = useState<string[]>([]);
  const dismissMergeNotice = useCallback(() => setMergeNotice([]), []);

  const applyCopy = useCallback(
    (copy: number) => {
      const found = copies.find(c => c.id === copy);
      if (found === undefined) return;
      // Not the old document over the new one: that would undo what the other person did meanwhile. What only I changed comes
      // back; what we both changed stays theirs (S5 §5.4).
      const theirs = savedRef.current;
      const move = schemaMove.current;
      const follow = (doc: WorkbookDoc) => (move === null || theirs.doc.schema !== 2 ? doc : toSchema2(doc, move));
      const merged = mergeDoc(follow(found.base.doc), follow(found.value.doc), theirs.doc);
      const name = found.value.name !== found.base.name && theirs.name === found.base.name ? found.value.name : theirs.name;
      // The copy went to a sheet of its own (one it added): that one is shown. Otherwise the open one stays.
      const goes = merged.doc.active_tab !== theirs.doc.active_tab;
      const next: EditorDoc = { name, doc: goes ? merged.doc : asViewed(merged.doc, viewedRef.current) };
      setMergeNotice(describeConflicts(merged.conflicts, found.value.doc, merged.doc));
      edit(() => next, { now: keyOf(next, viewedRef.current) !== keyOf(presentRef.current, viewedRef.current) });
    },
    [copies, edit],
  );

  useEffect(() => () => clearTimer(), [clearTimer]);

  // Permissions can arrive after the first render; a 403 from a PUT also turns writing off for good.
  useEffect(() => {
    writableRef.current = canWrite;
    if (!canWrite) statusRef.current = "readonly";
    else if (statusRef.current === "readonly") statusRef.current = "saved";
  }, [canWrite]);

  // No permission reads as view-only whatever the state holds; permission arriving later lifts a stale view-only.
  const held: SaveStatus = !canWrite || refused ? "readonly" : status === "readonly" ? "saved" : status;
  const shown: SaveStatus = held === "saved" && docWaiting > 0 ? "saving" : held;
  const together = coedit?.active() === true;

  const { present } = history;
  const value = useMemo(() => viewedValue(present, viewed), [present, viewed]);
  const savedValue = useMemo(() => (saved === present ? value : viewedValue(saved, viewed)), [present, saved, value, viewed]);

  return useMemo(
    () => ({
      value,
      saved: savedValue,
      version,
      status: shown,
      rejection,
      canUndo: !together && shown !== "readonly" && canUndo(history),
      canRedo: !together && shown !== "readonly" && canRedo(history),
      edit,
      look,
      undo,
      redo,
      reload,
      currentRev,
      shownRevs,
      adoptRev,
      adoptObjects,
      docNow,
      replay,
      tops,
      noteConflict,
      refreshRev,
      exclusive,
      restoreVersion,
      flushNow,
      unsavedCopies: copies,
      applyCopy,
      mergeNotice,
      dismissMergeNotice,
    }),
    [adoptObjects, adoptRev, docNow, replay, tops, applyCopy, mergeNotice, dismissMergeNotice, copies, currentRev, shownRevs, edit, exclusive, history, look, noteConflict, redo, refreshRev, reload, rejection, restoreVersion, flushNow, savedValue, shown, together, undo, value, version],
  );
}
