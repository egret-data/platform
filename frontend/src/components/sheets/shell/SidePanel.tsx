import { X } from "lucide-react";
import { useCallback, useState, type KeyboardEvent, type ReactNode } from "react";

import { Button } from "@/components/ui/button";

import { PANEL_TITLES, type PanelState } from "./panels";

export const PANEL_WIDTH_KEY = "egret.sheets.sidePanelWidth";
export const PANEL_DEFAULT = 320;
export const PANEL_MIN = 280;
export const PANEL_MAX = 560;
const STEP = 16;

const clamp = (n: number) => Math.min(PANEL_MAX, Math.max(PANEL_MIN, n));

function readWidth(): number {
  try {
    const n = Number(window.localStorage.getItem(PANEL_WIDTH_KEY));
    return Number.isFinite(n) && n > 0 ? clamp(n) : PANEL_DEFAULT;
  } catch {
    return PANEL_DEFAULT;
  }
}

function useWidth() {
  const [width, setWidth] = useState(readWidth);
  const update = useCallback((next: number) => {
    const w = clamp(next);
    setWidth(w);
    try {
      window.localStorage.setItem(PANEL_WIDTH_KEY, String(w));
    } catch {
      // A preference only: not stored, still applied.
    }
  }, []);
  return [width, update] as const;
}

/** The one right-hand panel of the workbook: a title row, a close button, a resize handle, and the pane it hosts. */
export function SidePanel({ panel, onClose, children }: { panel: PanelState | null; onClose: () => void; children: ReactNode }) {
  const [width, setWidth] = useWidth();
  if (panel === null) return null;
  const title = PANEL_TITLES[panel.kind];

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    // An open dropdown inside the panel took this Escape for itself (its handler ran first and marked it handled).
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.stopPropagation();
    onClose();
  };
  const onHandleKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "ArrowRight") setWidth(width + STEP);
    else if (event.key === "ArrowLeft") setWidth(width - STEP);
    else return;
    event.preventDefault();
  };
  const onHandleDown = (event: React.PointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    const startX = event.clientX;
    const startW = width;
    const move = (e: PointerEvent) => setWidth(startW + (startX - e.clientX));
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  return (
    // Escape is caught where it bubbles up from any control inside the panel; the aside itself is not a control.
    // eslint-disable-next-line jsx-a11y/no-noninteractive-element-interactions
    <aside aria-label={title} data-name="side-panel" onKeyDown={onKeyDown} style={{ "--panel-w": `${width}px` } as React.CSSProperties}
      // (`max-[769px]` is "narrower than 769 px", the mirror of `min-[769px]`; Tailwind 4 makes `max-*` exclusive.) Wide screens: a column at the right, as wide as the resize handle says. At 768 px and below it is a bottom sheet:
      // full width, pinned to the bottom edge, at most 45% of the viewport tall; the page keeps 45vh of room at its end (see SheetView) so the pivot, chart and tab bar can be scrolled clear of it.
      className="relative flex shrink-0 flex-col bg-background min-[769px]:w-[var(--panel-w)] min-[769px]:border-l max-[769px]:fixed max-[769px]:inset-x-0 max-[769px]:bottom-0 max-[769px]:z-40 max-[769px]:max-h-[45vh] max-[769px]:w-full max-[769px]:border-t max-[769px]:shadow-lg"
    >
      {/* The ARIA window splitter: a focusable separator that takes arrow keys and drags. */}
      {/* eslint-disable-next-line jsx-a11y/no-noninteractive-element-interactions */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize panel"
        aria-valuemin={PANEL_MIN}
        aria-valuemax={PANEL_MAX}
        aria-valuenow={width}
        // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
        tabIndex={0}
        onKeyDown={onHandleKey}
        onPointerDown={onHandleDown}
        className="absolute inset-y-0 -left-1 w-2 cursor-col-resize max-[769px]:hidden hover:bg-accent focus-visible:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      />
      <div className="flex items-center justify-between border-b px-3 py-2">
        <h2 className="text-sm font-semibold">{title}</h2>
        <Button type="button" variant="ghost" size="icon" aria-label="Close panel" onClick={onClose}>
          <X aria-hidden className="h-4 w-4" />
        </Button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">{children}</div>
    </aside>
  );
}
