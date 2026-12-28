import { useCallback, useEffect, useRef } from "react";

/**
 * Gives the focus back once a menu is gone. A page that is busy (rows being read anew) hears the next press before its own timers: the
 * menu that press opens would lose the focus to the first one's late call, and close. So whoever opens a menu calls `keep` first.
 */
export function useFocusAfterMenu(focus: () => void): { give: () => void; keep: () => void } {
  const timer = useRef<number | undefined>(undefined);
  const latest = useRef(focus);
  useEffect(() => {
    latest.current = focus;
  });
  const keep = useCallback(() => window.clearTimeout(timer.current), []);
  const give = useCallback(() => {
    // A menu may say more than once that it closed.
    keep();
    timer.current = window.setTimeout(() => latest.current(), 0);
  }, [keep]);
  useEffect(() => keep, [keep]);
  return { give, keep };
}
