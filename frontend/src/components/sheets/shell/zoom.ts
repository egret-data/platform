/** The zoom levels a viewer can pick, in percent. */
export const ZOOM_LEVELS = [50, 75, 90, 100, 125, 150, 200] as const;
export const DEFAULT_ZOOM = 100;
/** Zoom is the viewer's own, kept in this browser and never written to the workbook. */
export const ZOOM_KEY = "egret.sheets.zoom";

/** The stored zoom, or 100 % for anything unreadable (missing, not a number, not one of the levels, no storage). */
export function readZoom(storage: Pick<Storage, "getItem"> | undefined = globalThis.localStorage): number {
  try {
    const n = Number(storage?.getItem(ZOOM_KEY));
    return (ZOOM_LEVELS as readonly number[]).includes(n) ? n : DEFAULT_ZOOM;
  } catch {
    return DEFAULT_ZOOM;
  }
}

export function writeZoom(percent: number, storage: Pick<Storage, "setItem"> | undefined = globalThis.localStorage): void {
  try {
    storage?.setItem(ZOOM_KEY, String(percent));
  } catch {
    // Storage full or blocked: the zoom still applies for this visit.
  }
}
