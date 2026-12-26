import { useCallback, useRef, useState } from "react";

export type PanelKind = "history" | "columns" | "pivot" | "chart" | "connections" | "comments";

export interface PanelState {
  kind: PanelKind;
  tabKey?: string;
  openerId?: string;
}

export const PANEL_TITLES: Record<PanelKind, string> = {
  history: "Version history",
  columns: "Columns",
  pivot: "Pivot table",
  chart: "Chart",
  connections: "Data connections",
  comments: "Comments",
};

export const GRID_TEST_ID = "workbook-grid";

/** Where focus goes when the opener is gone: the grid's own canvas, else the grid container, never `body`. */
function focusGrid() {
  const area = document.querySelector<HTMLElement>(`[data-testid="${GRID_TEST_ID}"]`);
  if (area === null) return;
  const canvas = area.querySelector<HTMLElement>('canvas[tabindex="0"]');
  (canvas ?? area).focus();
}

/** One side panel at a time: opening another kind replaces it; closing hands focus back to what opened it. */
export function useSidePanel(): {
  panel: PanelState | null;
  open: (p: PanelState, opener?: HTMLElement | null) => void;
  close: () => void;
  /** Follows the active tab with no focus move: a pivot or chart tab shows its editor; `null` closes a pivot or chart editor only. */
  follow: (p: PanelState | null) => void;
} {
  const [panel, setPanel] = useState<PanelState | null>(null);
  const opener = useRef<HTMLElement | null>(null);

  const open = useCallback((next: PanelState, from?: HTMLElement | null) => {
    const active = document.activeElement;
    opener.current = from ?? (active instanceof HTMLElement && active !== document.body ? active : null);
    // The same panel again keeps its instance: same state object, so nothing remounts and its scroll stays.
    setPanel(prev => (prev !== null && prev.kind === next.kind && prev.tabKey === next.tabKey && prev.openerId === next.openerId ? prev : next));
  }, []);

  const close = useCallback(() => {
    setPanel(null);
    const el = opener.current;
    opener.current = null;
    if (el?.isConnected === true) el.focus();
    else focusGrid();
  }, []);

  const follow = useCallback((next: PanelState | null) => {
    opener.current = null;
    setPanel(prev => {
      // Leaving a pivot or chart tab closes only its editor; any other panel stays.
      if (next === null) return prev !== null && (prev.kind === "pivot" || prev.kind === "chart") ? null : prev;
      return prev !== null && prev.kind === next.kind && prev.tabKey === next.tabKey ? prev : next;
    });
  }, []);

  return { panel, open, close, follow };
}
