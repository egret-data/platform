import { useEffect, useState } from "react";

let shared: CanvasRenderingContext2D | null | undefined;

/** The one canvas the grid measures text on, or null where there is none (a test, no DOM). Callers set `font` before each measure. */
export function textCanvas(): CanvasRenderingContext2D | null {
  if (typeof document === "undefined") return null;
  if (shared === undefined) shared = document.createElement("canvas").getContext("2d") ?? null;
  return shared;
}

/**
 * Calls `onLoaded` each time fonts finish loading, and returns the way to stop. Safari has no `loadingdone` event: there,
 * a load is seen starting and `ready` (a new promise for each load) says when it is over. Others may call it twice.
 */
export function onFontsLoaded(fonts: EventTarget & { ready?: Promise<unknown>; status?: string }, onLoaded: () => void): () => void {
  let live = true;
  const done = () => {
    if (live) onLoaded();
  };
  const started = () => void fonts.ready?.then(done);
  if (fonts.status === "loading") started();
  fonts.addEventListener("loading", started);
  fonts.addEventListener("loadingdone", done);
  return () => {
    live = false;
    fonts.removeEventListener("loading", started);
    fonts.removeEventListener("loadingdone", done);
  };
}

/**
 * Counts the times fonts finished loading. A canvas is not repainted when its font arrives, as the page's text is, so
 * a grid rebuilds its theme (which repaints it) and its fitted widths on each new value.
 */
export function useFontRevision(): number {
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const fonts = document.fonts as FontFaceSet | undefined;
    return fonts === undefined ? undefined : onFontsLoaded(fonts, () => setRevision(r => r + 1));
  }, []);
  return revision;
}
