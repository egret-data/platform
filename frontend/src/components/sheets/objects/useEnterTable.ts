import { useEffect, useRef, type RefObject } from "react";
import type { TableHandle } from "./TableObject";

/** A table to go into at its first data cell: one just inserted. */
export interface EnterRequest {
  id: string;
  seq: number;
}

/** Its rows are read from the source first, so its grid can take this long to be there. */
const GIVE_UP_MS = 30_000;
/** A dialog or menu that is closing puts the focus somewhere of its own; that is not the person leaving. */
const CLOSING_MS = 400;

/**
 * Selects the asked table and its first data cell at once, and keeps the focus in it until its grid is there to take it. Ends
 * when the person goes elsewhere.
 */
export function useEnterTable({ id, handle, request, onSelect, onEntered }: { id: string; handle: RefObject<TableHandle | null>; request: EnterRequest | null; onSelect: (id: string) => void; onEntered: () => void }): void {
  const calls = useRef({ onSelect, onEntered });
  useEffect(() => {
    calls.current = { onSelect, onEntered };
  });
  const seq = request?.id === id ? request.seq : null;
  useEffect(() => {
    if (seq === null) return;
    const box = document.querySelector<HTMLElement>(`[data-object-id="${CSS.escape(id)}"]`);
    const begun = Date.now();
    calls.current.onSelect(id);
    handle.current?.enter({ row: 0, col: 0 });
    // A key pressed in the table may take the person out of it (an arrow at its edge, Escape): that is leaving, however soon.
    let keyed = false;
    const onKey = (event: KeyboardEvent) => {
      keyed ||= box?.contains(event.target as Node) === true;
    };
    const stop = () => {
      clearInterval(timer);
      document.removeEventListener("pointerdown", end, true);
      document.removeEventListener("keydown", onKey, true);
    };
    const end = () => {
      stop();
      calls.current.onEntered();
    };
    // The grid is focused as its canvas, or as the cell inside it that screen readers follow.
    const step = () => {
      const at = document.activeElement;
      if (box === null || !box.isConnected || Date.now() - begun > GIVE_UP_MS || (box.contains(at) && at?.closest("canvas") != null)) return end();
      const elsewhere = at !== null && at !== document.body && !box.contains(at);
      // A text field is where the person types next, never what a closing dialog goes back to.
      const typing = at?.matches("input, textarea") === true;
      if (elsewhere && (keyed || typing || Date.now() - begun > CLOSING_MS)) return end();
      if (box.querySelector("canvas") !== null) handle.current?.focus();
      // Until then on the table itself: a key pressed meanwhile must not reach the sheet's cell under it.
      else if (!box.contains(at)) box.querySelector<HTMLElement>("[data-name='table-object']")?.focus({ preventScroll: true });
    };
    const timer = setInterval(step, 50);
    // Any press ends it, one in the table too: a menu it opens would lose the focus again.
    document.addEventListener("pointerdown", end, true);
    document.addEventListener("keydown", onKey, true);
    step();
    return stop;
  }, [id, seq, handle]);
}
