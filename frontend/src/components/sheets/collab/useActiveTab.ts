import { useState } from "react";
import { chooseActive } from "./liveRefresh";

interface Seen {
  sig: string;
  tabs: { key: string; name: string }[];
  /** The tab shown instead of a deleted active one, with the sentence that says so; cleared when the document names a live tab again. */
  moved: { from: string; to: string; notice: string } | null;
}

/**
 * The tab the workbook screen shows. It is the document's `active_tab`, unless another editor deleted that tab (a re-open brought
 * the new list): then the next surviving tab, and a notice that says so. The document itself is not edited by the reader.
 */
export function useActiveTab(tabs: readonly { key: string; name: string }[], docActive: string): { activeKey: string; notice: string | null } {
  const sig = tabs.map(t => t.key).join("\n");
  const [seen, setSeen] = useState<Seen>({ sig, tabs: tabs.map(t => ({ key: t.key, name: t.name })), moved: null });
  if (seen.sig !== sig || (seen.moved !== null && tabs.some(t => t.key === docActive))) {
    const next = chooseActive(seen.tabs.map(t => t.key), docActive, tabs.map(t => t.key));
    const was = seen.tabs.find(t => t.key === docActive);
    const moved =
      next !== null && was !== undefined
        ? { from: docActive, to: next, notice: `The tab "${was.name}" was deleted by another editor. Showing "${tabs.find(t => t.key === next)?.name ?? next}".` }
        : tabs.some(t => t.key === docActive)
          ? null
          : seen.moved;
    setSeen({ sig, tabs: tabs.map(t => ({ key: t.key, name: t.name })), moved });
  }
  const live = seen.moved !== null && !tabs.some(t => t.key === docActive) && tabs.some(t => t.key === seen.moved?.to) ? seen.moved : null;
  return { activeKey: live?.to ?? docActive, notice: live?.notice ?? null };
}
