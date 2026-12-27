import type { SheetObject, SheetTab, WorkbookDoc } from "@/api/generated/model";
import { setObjects } from "./objects";

const same = (a: unknown, b: unknown) => a === b || JSON.stringify(a) === JSON.stringify(b);

/** The objects of a sheet after the step: what it took out goes, what it put back comes back, and a name it changed. The rest is as it is now. */
function replayObjects(now: readonly SheetObject[], from: readonly SheetObject[], to: readonly SheetObject[]): SheetObject[] {
  const was = new Map(from.map(o => [o.id, o] as const));
  const will = new Map(to.map(o => [o.id, o] as const));
  const kept = now
    .filter(o => will.has(o.id) || !was.has(o.id))
    .map(o => {
      const next = will.get(o.id);
      return next === undefined || !was.has(o.id) || was.get(o.id)!.name === next.name ? o : { ...o, name: next.name };
    });
  return [...kept, ...to.filter(o => !was.has(o.id) && !now.some(n => n.id === o.id))];
}

function replayTab(now: SheetTab, from: SheetTab, to: SheetTab): SheetTab {
  const next: Record<string, unknown> = { ...now };
  for (const field of new Set([...Object.keys(from), ...Object.keys(to)])) {
    if (field === "key" || field === "objects" || field === "content") continue;
    const target = (to as unknown as Record<string, unknown>)[field];
    if (same((from as unknown as Record<string, unknown>)[field], target)) continue;
    if (target === undefined) delete next[field];
    else next[field] = target;
  }
  return setObjects(next as unknown as SheetTab, replayObjects(now.objects ?? [], from.objects ?? [], to.objects ?? []));
}

/**
 * An undo or redo step of the document (`from` → `to`) made on what the document is now. Only what the step changed is changed, so a
 * step kept while other sheets were worked on does not take that work back. Tables, pivots and charts are changed by their own ops:
 * a step removes one or brings one back, and never puts an old one over a newer one.
 */
export function replayDoc(now: WorkbookDoc, from: WorkbookDoc, to: WorkbookDoc): WorkbookDoc {
  const was = new Map((from.tabs ?? []).map(t => [t.key, t] as const));
  const will = new Map((to.tabs ?? []).map(t => [t.key, t] as const));
  const present = now.tabs ?? [];
  let tabs = present.filter(t => will.has(t.key) || !was.has(t.key)).map(t => (was.has(t.key) && will.has(t.key) ? replayTab(t, was.get(t.key)!, will.get(t.key)!) : t));

  const both = (list: readonly SheetTab[] | undefined) => (list ?? []).map(t => t.key).filter(k => was.has(k) && will.has(k));
  if (!same(both(from.tabs), both(to.tabs))) {
    // The step moved a tab: the tabs it knows take its order, in the places they have now.
    const ordered = (to.tabs ?? []).flatMap(t => tabs.find(x => x.key === t.key) ?? []);
    let n = 0;
    tabs = tabs.map(t => (will.has(t.key) ? ordered[n++]! : t));
  }
  (to.tabs ?? []).forEach((tab, i, all) => {
    if (was.has(tab.key) || tabs.some(t => t.key === tab.key)) return;
    // Behind the tab it stood behind.
    const before = all.slice(0, i).reverse().find(t => tabs.some(x => x.key === t.key));
    const at = before === undefined ? 0 : tabs.findIndex(t => t.key === before.key) + 1;
    tabs = [...tabs.slice(0, at), tab, ...tabs.slice(at)];
  });

  let active = now.active_tab;
  if (!tabs.some(t => t.key === active)) {
    const at = present.findIndex(t => t.key === active);
    active = (present.slice(at + 1).find(t => tabs.some(x => x.key === t.key)) ?? tabs.at(-1))?.key ?? active;
  }
  return { ...now, tabs, active_tab: active };
}
