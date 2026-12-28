import { useCallback, useSyncExternalStore } from "react";
import { onSignOut } from "../collab/signOutSync";
import type { Place, RuleDraft } from "./condModel";

/** A rule being written. It outlives the panel and the sheet it is on, so closing either loses nothing typed; saving or discarding ends it. */
export interface OpenDraft {
  place: Place;
  /** The rule being changed; null for a new one. */
  id: string | null;
  draft: RuleDraft;
  /** What the form began with: equal to `draft` when nothing was typed. */
  from: RuleDraft;
}

const drafts = new Map<string, OpenDraft>();
const listeners = new Set<() => void>();
const tell = () => listeners.forEach(l => l());
const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};
const keyOf = (workbook: string, tab: string) => `${workbook}\u0000${tab}`;
// What the next person at this browser must not read.
onSignOut(() => {
  drafts.clear();
  tell();
});

export const isDirty = (d: OpenDraft | null) => d !== null && JSON.stringify(d.draft) !== JSON.stringify(d.from);

export function useCondDraft(workbook: string, tab: string): { open: OpenDraft | null; set: (next: OpenDraft | null) => void; anyDirty: boolean } {
  const key = keyOf(workbook, tab);
  const open = useSyncExternalStore(subscribe, () => drafts.get(key) ?? null);
  const anyDirty = useSyncExternalStore(subscribe, () => [...drafts].some(([k, d]) => k.startsWith(`${workbook}\u0000`) && isDirty(d)));
  const set = useCallback(
    (next: OpenDraft | null) => {
      if (next === null) drafts.delete(key);
      else drafts.set(key, next);
      tell();
    },
    [key],
  );
  return { open, set, anyDirty };
}
