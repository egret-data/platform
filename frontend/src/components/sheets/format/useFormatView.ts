import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CellRange } from "@/api/generated/model";
import type { CondSkip, CondStyle, FormatViewRequest, FormatViewResponse } from "./condTypes";

/** The server's limit for one request. */
export const FORMAT_MAX_CELLS = 5_000;
/** An area is asked for once it has been on screen this long: a fast scroll asks for where it ends. */
export const SETTLE_MS = 120;

export interface UseFormatViewOptions {
  /** `POST …/cells/format-view`. Read when it is called: a new function asks for nothing again. */
  post: (body: FormatViewRequest, signal: AbortSignal) => Promise<FormatViewResponse>;
  session: string | null;
  /** The revision of the values on screen. */
  rev: number;
  /** The values were read without being told their revision: it is `rev` or a later one, and an answer may be of either. */
  atLeast?: boolean;
  /** Goes up each time values were read again without a new revision: their colours are asked for again. */
  read?: number;
  /** Changes when rows, columns or rules moved: an address is another cell then, so its colour goes at once. */
  layout: string | number;
  /** The sheet has rules; without any nothing is asked. */
  hasRules: boolean;
  /** The rows and columns on screen; null before the grid knows. */
  area: CellRange | null;
  /** Cells outside `area` that are on screen too: frozen columns, and the first cell of a merged area that begins further up. */
  also?: readonly CellRange[];
}

export interface FormatView {
  /** What the rules set on the cell; a new function each time the colours change. */
  styleAt: (row: number, col: number) => CondStyle | undefined;
  skipped: readonly CondSkip[];
  /** The colours could not be read; the values are not concerned. */
  failed: boolean;
  /** Asks again after a failure. */
  retry: () => void;
}

interface Shown {
  scope: string;
  rev: number;
  read: number;
  area: CellRange | null;
  also: readonly CellRange[];
  styles: ReadonlyMap<string, CondStyle>;
  skipped: readonly CondSkip[];
  failed: boolean;
}

const NOTHING: Shown = { scope: "", rev: -1, read: 0, area: null, also: [], styles: new Map(), skipped: [], failed: false };

/** The area in requests of at most `FORMAT_MAX_CELLS` cells, whole rows each where a row fits. */
export function splitArea({ r0, c0, r1, c1 }: CellRange): CellRange[] {
  const out: CellRange[] = [];
  for (let c = c0; c <= c1; c += FORMAT_MAX_CELLS) {
    const right = Math.min(c1, c + FORMAT_MAX_CELLS - 1);
    const rows = Math.max(1, Math.floor(FORMAT_MAX_CELLS / (right - c + 1)));
    for (let r = r0; r <= r1; r += rows) out.push({ r0: r, c0: c, r1: Math.min(r1, r + rows - 1), c1: right });
  }
  return out;
}

const NO_MORE: readonly CellRange[] = [];
const covers = (a: CellRange, b: CellRange) => b.r0 >= a.r0 && b.r1 <= a.r1 && b.c0 >= a.c0 && b.c1 <= a.c1;

/**
 * The rules' colours for the cells on screen, worked out by the server from this viewer's own values. After an edit the colours of
 * before stay until the answer, and go when there is none to use: it failed, or it is of another revision.
 */
export function useFormatView({ post, session, rev, atLeast = false, read = 0, layout, hasRules, area, also = NO_MORE }: UseFormatViewOptions): FormatView {
  const postRef = useRef(post);
  useEffect(() => {
    postRef.current = post;
  });
  const scope = JSON.stringify([session, layout]);
  const [shown, setShown] = useState<Shown>(NOTHING);
  const known = useRef(shown);
  const show = useCallback((next: Shown) => {
    known.current = next;
    setShown(next);
  }, []);
  const at = area === null ? null : JSON.stringify([area, ...also]);
  const [attempt, setAttempt] = useState(0);
  const retry = useCallback(() => setAttempt(n => n + 1), []);

  useEffect(() => {
    if (!hasRules || at === null) return;
    const [wanted, ...more] = JSON.parse(at) as [CellRange, ...CellRange[]];
    const { current } = known;
    if (current.scope === scope && current.rev === rev && current.read === read && !current.failed && current.area !== null) {
      const known = [current.area, ...current.also];
      if ([wanted, ...more].every(w => known.some(k => covers(k, w)))) return;
    }
    const ctl = new AbortController();
    const timer = setTimeout(() => {
      Promise.all([wanted, ...more].flatMap(splitArea).map(range => postRef.current({ session, range }, ctl.signal))).then(
        replies => {
          if (ctl.signal.aborted) return;
          if (replies.some(reply => (atLeast ? reply.rev < rev || reply.rev !== replies[0]!.rev : reply.rev !== rev))) {
            show({ ...NOTHING, scope });
            return;
          }
          const styles = new Map<string, CondStyle>();
          const skipped = new Map<string, CondSkip>();
          for (const reply of replies) {
            for (const [r, c, i] of reply.cells as [number, number, number][]) if (reply.styles[i] !== undefined) styles.set(`${r}:${c}`, reply.styles[i]);
            for (const skip of reply.skipped) skipped.set(skip.rule, skip);
          }
          show({ scope, rev, read, area: wanted, also: more, styles, skipped: [...skipped.values()], failed: false });
        },
        () => {
          if (!ctl.signal.aborted) {
            show({ ...NOTHING, scope, rev, failed: true });
            // The other parts of the area are of no use now.
            ctl.abort();
          }
        },
      );
    }, SETTLE_MS);
    return () => {
      clearTimeout(timer);
      ctl.abort();
    };
  }, [hasRules, at, rev, atLeast, read, attempt, scope, session, show]);

  const now = hasRules && shown.scope === scope ? shown : NOTHING;
  return useMemo(() => ({ styleAt: (row, col) => now.styles.get(`${row}:${col}`), skipped: now.skipped, failed: now.failed, retry }), [now, retry]);
}
