// S5 §5.4: a kept document change is merged into the server's document, not replayed over it. Pure: no React, no I/O.
import type { SheetTab, WorkbookDoc } from "@/api/generated/model";
import { uniqueTabName } from "../doc/docOps";

/**
 * A place where both sides changed the same thing differently; theirs was kept. `tab` is a tab key, or null for the
 * document's tab order. `field` is a tab field name, or `deleted` (one side deleted the tab, the other changed it, or
 * both deletions together would leave no tab), `added` (both added a different tab under one key) or `order`. A `name`
 * conflict is also listed when my name for a tab clashed with one of theirs and mine was given a free name.
 */
export interface DocConflict {
  tab: string | null;
  field: string;
}

/** Tab fields this client understands and merges one by one. Any other tab field is kept from theirs. */
const TAB_FIELDS = ["name", "kind", "source", "calculated", "columns", "order", "frozen", "sort", "filters", "viz"] as const;

type Json = unknown;

/** Deep equality of JSON values; object key order does not count, and a missing key equals `undefined`. */
function same(a: Json, b: Json): boolean {
  if (a === b) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a)) {
    const bs = b as Json[];
    return a.length === bs.length && a.every((x, i) => same(x, bs[i]));
  }
  const ao = a as Record<string, Json>;
  const bo = b as Record<string, Json>;
  const names = new Set([...Object.keys(ao), ...Object.keys(bo)]);
  for (const n of names) if (!same(ao[n], bo[n])) return false;
  return true;
}

const copy = <T,>(value: T): T => (value === undefined ? value : (JSON.parse(JSON.stringify(value)) as T));

/** Three-way pick of one value: the side that changed it wins; both changed differently keeps theirs. */
function pick3(base: Json, mine: Json, theirs: Json): { value: Json; conflict: boolean } {
  if (same(mine, base) || same(mine, theirs)) return { value: theirs, conflict: false };
  if (same(theirs, base)) return { value: mine, conflict: false };
  return { value: theirs, conflict: true };
}

const withoutContent = (t: SheetTab): Omit<SheetTab, "content"> => {
  const { content: _content, ...rest } = t;
  return rest;
};

function setField(target: Record<string, Json>, name: string, value: Json): void {
  if (value === undefined) delete target[name];
  else target[name] = copy(value);
}

/** One tab present in all three documents: known fields three-way, content and unknown fields from theirs. */
function mergeTab(base: SheetTab, mine: SheetTab, theirs: SheetTab, conflicts: DocConflict[]): SheetTab {
  const out = copy(theirs) as unknown as Record<string, Json>;
  const b = base as unknown as Record<string, Json>;
  const m = mine as unknown as Record<string, Json>;
  const t = theirs as unknown as Record<string, Json>;
  for (const field of TAB_FIELDS) {
    const { value, conflict } = pick3(b[field], m[field], t[field]);
    setField(out, field, value);
    if (conflict) conflicts.push({ tab: theirs.key, field });
  }
  return out as unknown as SheetTab;
}

const indexByKey = (tabs: readonly SheetTab[]) => new Map(tabs.map(t => [t.key, t]));

/** The keys of `order` that are in `keep`, in that order. */
const project = (order: readonly string[], keep: ReadonlySet<string>) => order.filter(k => keep.has(k));

/**
 * The tab list: the order of tabs all three share decided three-way, then their other tabs placed after the tab they
 * follow in their document, then my new tabs after the tab they follow in mine.
 */
function arrange(
  baseTabs: readonly SheetTab[],
  mineTabs: readonly SheetTab[],
  theirTabs: readonly SheetTab[],
  merged: ReadonlyMap<string, SheetTab>,
  conflicts: DocConflict[],
): SheetTab[] {
  const inBase = new Set(baseTabs.map(t => t.key));
  const inMine = new Set(mineTabs.map(t => t.key));
  const inTheirs = new Set(theirTabs.map(t => t.key));
  const shared = new Set([...inBase].filter(k => inMine.has(k) && inTheirs.has(k) && merged.has(k)));
  const orderB = project(baseTabs.map(t => t.key), shared);
  const orderM = project(mineTabs.map(t => t.key), shared);
  const orderT = project(theirTabs.map(t => t.key), shared);
  let winner = orderT;
  if (same(orderT, orderB)) winner = orderM;
  else if (!same(orderM, orderB) && !same(orderM, orderT)) conflicts.push({ tab: null, field: "order" });

  const sequence = [...winner];
  // Their other tabs, then my new ones, each after the nearest tab before it in its own document that is placed.
  const place = (tabs: readonly SheetTab[]) => {
    let previous: string | null = null;
    for (const t of tabs) {
      if (merged.has(t.key) && !sequence.includes(t.key)) {
        sequence.splice(previous === null ? 0 : sequence.indexOf(previous) + 1, 0, t.key);
      }
      if (sequence.includes(t.key)) previous = t.key;
    }
  };
  place(theirTabs);
  place(mineTabs);
  return sequence.map(k => merged.get(k)!);
}

/** Two tab names clash as the server folds them (`fold_tab_name`): trimmed, NFC, lower case. */
const fold = (name: string) => name.trim().normalize("NFC").toLowerCase();

/**
 * A name of mine (a tab I renamed, or my new tab) that clashes with one of theirs would give the document two tabs with
 * one name, which the server refuses. Theirs keep their names; mine get the first free "Name (2)", listed on `name`.
 */
function freeNames(tabs: SheetTab[], theirs: ReadonlyMap<string, SheetTab>, conflicts: DocConflict[]): SheetTab[] {
  const isTheirs = (t: SheetTab) => {
    const tt = theirs.get(t.key);
    return tt !== undefined && fold(tt.name) === fold(t.name);
  };
  const theirNames = new Set(tabs.filter(isTheirs).map(t => fold(t.name)));
  const clashes = new Set(tabs.filter(t => !isTheirs(t) && theirNames.has(fold(t.name))).map(t => t.key));
  if (clashes.size === 0) return tabs;
  const taken = tabs.filter(t => !clashes.has(t.key)).map(t => ({ name: t.name.trim() }));
  return tabs.map(t => {
    if (!clashes.has(t.key)) return t;
    const name = uniqueTabName(t.name, taken);
    taken.push({ name });
    conflicts.push({ tab: t.key, field: "name" });
    return { ...t, name };
  });
}

/**
 * Merges my kept change (`mine`, made from `base`) into the server's document (`theirs`), per tab and per field.
 * A field only I changed takes mine; a field both changed differently keeps theirs and is listed. A name of mine that
 * clashes with theirs gets a free one, and the result never loses every tab while theirs has one. Content hashes,
 * the schema and any field this client does not know are always theirs. The inputs are not changed, and the result
 * shares no object with them.
 */
export function mergeDoc(base: WorkbookDoc, mine: WorkbookDoc, theirs: WorkbookDoc): { doc: WorkbookDoc; conflicts: DocConflict[] } {
  const conflicts: DocConflict[] = [];
  const baseTabs = base.tabs ?? [];
  const mineTabs = mine.tabs ?? [];
  const theirTabs = theirs.tabs ?? [];
  const b = indexByKey(baseTabs);
  const m = indexByKey(mineTabs);
  const t = indexByKey(theirTabs);
  const merged = new Map<string, SheetTab>();

  for (const key of new Set([...b.keys(), ...m.keys(), ...t.keys()])) {
    const bt = b.get(key);
    const mt = m.get(key);
    const tt = t.get(key);
    if (bt !== undefined) {
      if (mt !== undefined && tt !== undefined) merged.set(key, mergeTab(bt, mt, tt, conflicts));
      else if (tt !== undefined) {
        // I deleted it: gone unless they changed it, then theirs stays.
        if (!same(withoutContent(tt), withoutContent(bt))) {
          merged.set(key, copy(tt));
          conflicts.push({ tab: key, field: "deleted" });
        }
      } else if (mt !== undefined && !same(withoutContent(mt), withoutContent(bt))) {
        // They deleted it after I changed it: it stays deleted, and my change is listed.
        conflicts.push({ tab: key, field: "deleted" });
      }
    } else if (mt !== undefined && tt !== undefined) {
      merged.set(key, copy(tt));
      if (!same(withoutContent(mt), withoutContent(tt))) conflicts.push({ tab: key, field: "added" });
    } else if (tt !== undefined) merged.set(key, copy(tt));
    else if (mt !== undefined) merged.set(key, copy(mt));
  }

  // My deletions and theirs together removed every tab: keep theirs, so the document is never empty.
  if (merged.size === 0) {
    for (const tt of theirTabs) {
      merged.set(tt.key, copy(tt));
      conflicts.push({ tab: tt.key, field: "deleted" });
    }
  }

  const tabs = freeNames(arrange(baseTabs, mineTabs, theirTabs, merged, conflicts), t, conflicts);

  // Document fields: theirs for all but the tab list and the active tab, so a newer schema's fields survive.
  const out = copy(theirs) as WorkbookDoc;
  if (tabs.length > 0 || theirs.tabs !== undefined || mine.tabs !== undefined) out.tabs = tabs;
  const active = pick3(base.active_tab, mine.active_tab, theirs.active_tab).value as string;
  const keys = new Set(tabs.map(x => x.key));
  out.active_tab = keys.size === 0 || keys.has(active) ? active : keys.has(theirs.active_tab) ? theirs.active_tab : tabs[0]!.key;
  return { doc: out, conflicts };
}
