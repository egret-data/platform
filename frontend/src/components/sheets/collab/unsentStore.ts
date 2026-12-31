// S5 §5.1: the tab's own copy of writes the server has not acknowledged. It lives in sessionStorage (this tab only,
// gone when the tab closes), keyed by user and workbook, and holds only that user's own typing. Every access is
// wrapped: a full or forbidden storage never breaks the grid.
import type { WorkbookDoc } from "@/api/generated/model";
import { tabOf } from "../grid/sheet/opTab";
import type { CellOp } from "../grid/sheet/types";

export interface Unsent {
  /** The workbook `rev` the ops were made on. */
  baseRev: number;
  ops: CellOp[];
  /** A pending document change: the document it was made from, and mine. */
  doc?: { base: WorkbookDoc; mine: WorkbookDoc };
  /** The tab names of the workbook when the ops were made: a kept formula that names one that is gone is never reapplied. */
  tabNames?: string[];
  /** The tab keys, in the same order as `tabNames`: tells a name that now belongs to another tab. */
  tabKeys?: string[];
  /**
   * Indices into `ops` of ops that were in a request when the copy was last written: the server may have applied them
   * already, so an op that is not safe to do twice (a move, an insert…) is never offered again for them.
   */
  sent?: number[];
  /**
   * Who put each op here, in the order of `ops`: the write queue of one opened tab ("" for an op that is on a list and waits for nobody).
   * A queue whose tab was left still gets its answers, and then takes out its own ops and no one else's.
   */
  by?: string[];
}

/** One kept op with what the copy says about it. */
export interface UnsentEntry {
  op: CellOp;
  sent: boolean;
  by: string;
}

export function entriesOf(u: Unsent | null): UnsentEntry[] {
  if (u === null) return [];
  const sent = new Set(u.sent ?? []);
  return u.ops.map((op, i) => ({ op, sent: sent.has(i), by: u.by?.[i] ?? "" }));
}

/** What a copy says beside its ops. */
export function aboutOf(u: Unsent): Omit<Unsent, "ops" | "sent" | "by"> {
  return { baseRev: u.baseRev, doc: u.doc, tabNames: u.tabNames, tabKeys: u.tabKeys };
}

/** The copy that holds `entries`, or null when there are none. */
export function unsentOf(entries: readonly UnsentEntry[], about: Omit<Unsent, "ops" | "sent" | "by">): Unsent | null {
  if (entries.length === 0) return null;
  const sent = entries.flatMap((e, i) => (e.sent ? [i] : []));
  return { ...about, ops: entries.map(e => e.op), ...(sent.length > 0 ? { sent } : {}), ...(entries.some(e => e.by !== "") ? { by: entries.map(e => e.by) } : {}) };
}

/** 1 MB of UTF-8. Above it the copy is not kept and the screen says the changes are only in this tab. */
export const UNSENT_MAX_BYTES = 1024 * 1024;

/** Co-editing: one request that has not been answered yet, with what it needs to go again after a reload. */
export interface CoeditUnsentWrite {
  ops: CellOp[];
  /** The workbook rev the write was made on. */
  baseRev: number;
  /** The write's id (X-Egret-Sheet-Write): a retry after a reload is the same write to the server. */
  writeId: string | null;
  /** The sheet it goes to, when it is not this tab's own (an undo step from another sheet). */
  tab?: string | null;
}

/** Co-editing: one sheet tab's unsent queue and kept text, kept across a reload in this browser tab. */
export interface CoeditUnsentTab {
  writes: CoeditUnsentWrite[];
  kept?: { ops: CellOp[]; why: string | null };
  /** The sheet's name when it was last stored: a deleted sheet is still known by its name. */
  name?: string;
}

const PREFIX = "egret:sheets:unsent:";
const userPrefix = (user: string) => `${PREFIX}${encodeURIComponent(user)}:`;
const keyOf = (user: string, wb: string) => `${userPrefix(user)}${encodeURIComponent(wb)}`;
const coeditKeyOf = (user: string, wb: string, tab: string) => `${keyOf(user, wb)}:coedit:${encodeURIComponent(tab)}`;

type UnsentChange = (user: string, wb: string | null) => void;
const changeListeners = new Set<UnsentChange>();

/** Called when a workbook's kept copy is saved or cleared: the header reads it for tabs no pane shows. */
export function onUnsentChange(listener: UnsentChange): () => void {
  changeListeners.add(listener);
  return () => {
    changeListeners.delete(listener);
  };
}

function announce(user: string, wb: string | null): void {
  for (const listener of [...changeListeners]) listener(user, wb);
}

function storage(): Storage | null {
  try {
    return window.sessionStorage;
  } catch {
    return null;
  }
}

function remove(key: string): void {
  try {
    storage()?.removeItem(key);
  } catch {
    // Nothing to do: storage that cannot be written holds nothing of ours.
  }
}

/** The workbooks that were closed to their user while this page was open (access taken away, or moved to Trash). */
const shut = new Set<string>();

/** The workbook closed to this user: drops their copies of it, and a write that answers later keeps nothing. */
export function shutUnsent(user: string, wb: string): void {
  shut.add(keyOf(user, wb));
  clearUnsent(user, wb);
}

/** The workbook opened for this user again: their edits are kept as before. */
export function reopenUnsent(user: string, wb: string): void {
  shut.delete(keyOf(user, wb));
}

/**
 * Keeps `u` for this user and workbook, replacing any earlier copy. `too_large` when it is over 1 MB or the storage
 * is full or forbidden: the copy is then not kept, and the older copy stays.
 */
export function saveUnsent(user: string, wb: string, u: Unsent): "saved" | "too_large" {
  const key = keyOf(user, wb);
  if (shut.has(key)) return "saved";
  const text = JSON.stringify(u);
  let result: "saved" | "too_large" = "saved";
  if (new TextEncoder().encode(text).length > UNSENT_MAX_BYTES) {
    result = "too_large";
  } else {
    try {
      const s = storage();
      if (s === null) result = "too_large";
      else s.setItem(key, text);
    } catch {
      result = "too_large";
    }
  }
  announce(user, wb);
  return result;
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

function isUnsent(v: unknown): v is Unsent {
  if (!isObject(v)) return false;
  if (typeof v.baseRev !== "number" || !Number.isInteger(v.baseRev) || v.baseRev < 0) return false;
  if (!Array.isArray(v.ops) || !v.ops.every(op => isObject(op) && typeof op.op === "string")) return false;
  if (v.tabNames !== undefined && !(Array.isArray(v.tabNames) && v.tabNames.every(n => typeof n === "string"))) return false;
  if (v.tabKeys !== undefined && !(Array.isArray(v.tabKeys) && v.tabKeys.every(n => typeof n === "string"))) return false;
  if (v.sent !== undefined && !(Array.isArray(v.sent) && v.sent.every(n => typeof n === "number" && Number.isInteger(n) && n >= 0))) return false;
  if (v.by !== undefined && !(Array.isArray(v.by) && v.by.every(n => typeof n === "string"))) return false;
  if (v.doc === undefined) return true;
  return isObject(v.doc) && isObject(v.doc.base) && isObject(v.doc.mine);
}

/** This user's kept copy for the workbook, or null when there is none or it cannot be read. */
export function loadUnsent(user: string, wb: string): Unsent | null {
  try {
    const raw = storage()?.getItem(keyOf(user, wb)) ?? null;
    if (raw === null) return null;
    const parsed: unknown = JSON.parse(raw);
    return isUnsent(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function isCoeditUnsentTab(v: unknown): v is CoeditUnsentTab {
  if (!isObject(v) || !Array.isArray(v.writes)) return false;
  for (const write of v.writes) {
    if (!isObject(write) || !Array.isArray(write.ops) || !write.ops.every(op => isObject(op) && typeof op.op === "string")) return false;
    if (typeof write.baseRev !== "number" || !Number.isInteger(write.baseRev) || write.baseRev < 0) return false;
    if (write.writeId !== null && typeof write.writeId !== "string") return false;
    if (write.tab !== undefined && write.tab !== null && typeof write.tab !== "string") return false;
  }
  if (v.name !== undefined && typeof v.name !== "string") return false;
  if (v.kept === undefined) return true;
  return isObject(v.kept) && Array.isArray(v.kept.ops) && v.kept.ops.every(op => isObject(op) && typeof op.op === "string") && (v.kept.why === null || typeof v.kept.why === "string");
}

/** Co-editing: the tab keys of this user and workbook that have a stored queue or kept text. */
export function listCoeditUnsentTabs(user: string, wb: string): string[] {
  const prefix = `${keyOf(user, wb)}:coedit:`;
  const tabs: string[] = [];
  try {
    const s = storage();
    if (s === null) return [];
    for (let i = 0; i < s.length; i++) {
      const key = s.key(i);
      if (key?.startsWith(prefix) !== true) continue;
      try {
        tabs.push(decodeURIComponent(key.slice(prefix.length)));
      } catch {
        // A key we cannot decode is not a tab we stored.
      }
    }
  } catch {
    // As in remove().
  }
  return [...new Set(tabs)];
}

/** Co-editing: what this tab's controller still waits to send, and kept text, or null. */
export function loadCoeditUnsent(user: string, wb: string, tab: string): CoeditUnsentTab | null {
  try {
    const raw = storage()?.getItem(coeditKeyOf(user, wb, tab)) ?? null;
    if (raw === null) return null;
    const parsed: unknown = JSON.parse(raw);
    return isCoeditUnsentTab(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function byteSize(text: string): number {
  return new TextEncoder().encode(text).length;
}

/** The oldest writes and kept ops (`oldest first`) that fit in 1 MB; null when not even one fits. */
function fitCoeditUnsent(value: CoeditUnsentTab): CoeditUnsentTab | null {
  const shell: CoeditUnsentTab = {
    writes: [],
    ...(value.name === undefined ? {} : { name: value.name }),
    ...(value.kept === undefined ? {} : { kept: { ops: [], why: value.kept.why } }),
  };
  let used = byteSize(JSON.stringify(shell));
  const writes: CoeditUnsentWrite[] = [];
  for (const write of value.writes) {
    const bytes = byteSize(JSON.stringify(write)) + (writes.length === 0 ? 0 : 1);
    if (used + bytes > UNSENT_MAX_BYTES) break;
    used += bytes;
    writes.push(write);
  }
  let kept: CoeditUnsentTab["kept"] | undefined;
  if (value.kept !== undefined) {
    const ops: CellOp[] = [];
    for (const op of value.kept.ops) {
      const bytes = byteSize(JSON.stringify(op)) + (ops.length === 0 ? 0 : 1);
      if (used + bytes > UNSENT_MAX_BYTES) break;
      used += bytes;
      ops.push(op);
    }
    if (ops.length > 0) kept = { ops, why: value.kept.why };
  }
  if (writes.length === 0 && kept === undefined) return null;
  const out: CoeditUnsentTab = { writes, ...(value.name === undefined ? {} : { name: value.name }), ...(kept === undefined ? {} : { kept }) };
  return byteSize(JSON.stringify(out)) <= UNSENT_MAX_BYTES ? out : null;
}

/**
 * Co-editing: keeps one tab's unsent state (replacing its earlier copy) or clears it when null. Above 1 MB the oldest
 * writes and kept ops that fit are stored (`trimmed`), so a reload still sends what it can; the rest is only in this tab.
 */
export function saveCoeditUnsent(user: string, wb: string, tab: string, value: CoeditUnsentTab | null): "saved" | "trimmed" | "too_large" {
  const key = coeditKeyOf(user, wb, tab);
  if (shut.has(keyOf(user, wb)) || value === null || (value.writes.length === 0 && value.kept === undefined)) {
    remove(key);
    return "saved";
  }
  let stored = value;
  let trimmed = false;
  if (byteSize(JSON.stringify(value)) > UNSENT_MAX_BYTES) {
    const fit = fitCoeditUnsent(value);
    if (fit === null) {
      remove(key);
      return "too_large";
    }
    stored = fit;
    trimmed = true;
  }
  const text = JSON.stringify(stored);
  try {
    const s = storage();
    if (s === null) return "too_large";
    s.setItem(key, text);
    return trimmed ? "trimmed" : "saved";
  } catch {
    remove(key);
    return "too_large";
  }
}

/** Drops one-editor entries copied from co-editing while it was turning off, once co-editing owns them again. */
export function dropOffUnsent(user: string, wb: string): void {
  const saved = loadUnsent(user, wb);
  if (saved === null) return;
  const entries = entriesOf(saved);
  const kept = entries.filter(e => !e.by.startsWith("off."));
  if (kept.length === entries.length) return;
  const next = unsentOf(kept, aboutOf(saved));
  if (next === null) clearUnsentWorkbook(user, wb);
  else saveUnsent(user, wb, next);
}

/** Drops this user's one-editor kept copy of a workbook; co-editing tabs' queues stay. */
export function clearUnsentWorkbook(user: string, wb: string): void {
  remove(keyOf(user, wb));
  announce(user, wb);
}

/** Drops this user's copy for one workbook, or every copy of this user when `wb` is left out (sign-out). */
export function clearUnsent(user: string, wb?: string): void {
  if (wb !== undefined) {
    // The workbook's own list and its co-editing tabs' queues.
    const prefix = keyOf(user, wb);
    try {
      const s = storage();
      if (s === null) {
        announce(user, wb);
        return;
      }
      const mine: string[] = [];
      for (let i = 0; i < s.length; i++) {
        const key = s.key(i);
        if (key === prefix || key?.startsWith(`${prefix}:coedit:`) === true) mine.push(key);
      }
      for (const key of mine) s.removeItem(key);
    } catch {
      // As in remove().
    }
    announce(user, wb);
    return;
  }
  try {
    const s = storage();
    if (s === null) return;
    const prefix = userPrefix(user);
    const mine: string[] = [];
    for (let i = 0; i < s.length; i++) {
      const key = s.key(i);
      if (key?.startsWith(prefix) === true) mine.push(key);
    }
    for (const key of mine) s.removeItem(key);
  } catch {
    // As in remove().
  }
  announce(user, null);
}

function removeWhere(drop: (key: string) => boolean): void {
  try {
    const s = storage();
    if (s === null) return;
    const doomed: string[] = [];
    for (let i = 0; i < s.length; i++) {
      const key = s.key(i);
      if (key?.startsWith(PREFIX) === true && drop(key)) doomed.push(key);
    }
    for (const key of doomed) s.removeItem(key);
  } catch {
    // As in remove().
  }
}

/** Drops every kept copy of every user in this tab (sign-out). */
export function clearAllUnsent(): void {
  removeWhere(() => true);
}

/** Drops the kept copies of every user but `user` (another person signed in on this browser tab). */
export function clearUnsentExcept(user: string): void {
  const mine = userPrefix(user);
  removeWhere(key => !key.startsWith(mine));
}

type LeftBehind = (user: string, wb: string, writer: string, entries: readonly UnsentEntry[]) => void;
const listeners = new Set<LeftBehind>();

/** Called when the write queue of a tab that was left has an answer: `entries` is what it still waits for. */
export function onLeftBehind(listener: LeftBehind): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * A queue whose tab was left tells what it still waits for. Only its own ops change: other queues have written since, and what
 * they (and the list on screen) hold is theirs. `about` is used when the copy is new.
 */
export function updateLeftBehind(user: string, wb: string, writer: string, entries: readonly UnsentEntry[], about: Omit<Unsent, "ops" | "sent" | "by">): void {
  const stored = loadUnsent(user, wb);
  const others = entriesOf(stored).filter(e => e.by !== writer);
  const base = others.length > 0 && stored !== null ? { ...about, baseRev: Math.min(stored.baseRev, about.baseRev) } : about;
  const next = unsentOf([...others, ...entries], base);
  if (next === null) clearUnsent(user, wb);
  else saveUnsent(user, wb, next);
  for (const listener of listeners) listener(user, wb, writer, entries);
}

/** The ops of `u` that belong to `tab` (an op without a tab belongs to it), which of them were in flight, and what is left for the other tabs. */
export function splitByTab(u: Unsent, tab: string): { mine: CellOp[]; mineSent: boolean[]; rest: Unsent | null } {
  const isMine = (e: UnsentEntry) => (tabOf(e.op) ?? tab) === tab;
  const entries = entriesOf(u);
  const mine = entries.filter(isMine);
  return { mine: mine.map(e => e.op), mineSent: mine.map(e => e.sent), rest: unsentOf(entries.filter(e => !isMine(e)), aboutOf(u)) };
}
