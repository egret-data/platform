import { useCallback, useEffect, useRef, useState, type RefObject } from "react";

/**
 * Calls `onFrame` at most once per animation frame after the host grid scrolled or its view changed size. Nothing is kept in
 * state: a scroll never renders. The returned function asks for such a frame.
 */
export function useHostScroll(scroller: HTMLElement | null, onFrame: () => void): () => void {
  const run = useRef(onFrame);
  useEffect(() => {
    run.current = onFrame;
  });
  const frame = useRef(0);
  const ask = useCallback(() => {
    if (frame.current !== 0) return;
    frame.current = requestAnimationFrame(() => {
      frame.current = 0;
      run.current();
    });
  }, []);
  useEffect(() => {
    if (scroller === null) return;
    scroller.addEventListener("scroll", ask, { passive: true });
    const size = new ResizeObserver(ask);
    size.observe(scroller);
    return () => {
      scroller.removeEventListener("scroll", ask);
      size.disconnect();
      if (frame.current !== 0) cancelAnimationFrame(frame.current);
      frame.current = 0;
    };
  }, [scroller, ask]);
  return ask;
}

/** The element of the host grid that scrolls. The grid makes it only once it has a size, and makes a new one when it is mounted again. */
export function useHostScroller(frame: RefObject<HTMLElement | null>): HTMLElement | null {
  const [scroller, setScroller] = useState<HTMLElement | null>(null);
  useEffect(() => {
    const host = frame.current;
    if (host === null) return;
    let found: HTMLElement | null = null;
    const look = () => {
      if (found?.isConnected === true) return;
      // The first one: an object may hold a grid of its own, which comes after the host's.
      found = host.querySelector<HTMLElement>(".dvn-scroller");
      setScroller(found);
    };
    look();
    const watch = new MutationObserver(look);
    watch.observe(host, { childList: true, subtree: true });
    return () => watch.disconnect();
  }, [frame]);
  return scroller;
}
