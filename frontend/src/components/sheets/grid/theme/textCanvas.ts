import { useEffect, useState } from "react";

let shared: CanvasRenderingContext2D | null | undefined;

/**
 * The one canvas the grid measures text on, or null where there is none (a test, no DOM). It hangs off <html>, unseen:
 * index.css gives the canvases there the grid's aligned digits, and a canvas outside the document takes no CSS, so it
 * would measure "1111" narrower than the grid paints it. Callers set `font` before each measure.
 */
export function textCanvas(): CanvasRenderingContext2D | null {
  if (typeof document === "undefined") return null;
  if (shared === undefined) {
    const canvas = document.createElement("canvas");
    shared = canvas.getContext("2d") ?? null;
    if (shared !== null) {
      canvas.style.display = "none";
      canvas.setAttribute("aria-hidden", "true");
      canvas.dataset.name = "sheet-text-measure";
      document.documentElement.append(canvas);
    }
  }
  return shared;
}

/**
 * Counts the times fonts finished loading. A canvas is not repainted when its font arrives, as the page's text is, so
 * a grid rebuilds its theme (which repaints it) and its fitted widths on each new value.
 */
export function useFontRevision(): number {
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const fonts = document.fonts as FontFaceSet | undefined;
    const onLoaded = () => setRevision(r => r + 1);
    fonts?.addEventListener("loadingdone", onLoaded);
    return () => fonts?.removeEventListener("loadingdone", onLoaded);
  }, []);
  return revision;
}
