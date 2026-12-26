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
    const end = () => {
      clearInterval(timer);
      document.removeEventListener("pointerdown", onPress, true);
      calls.current.onEntered();
    };
    const onPress = (event: Event) => {
      if (!(event.target instanceof Node) || box?.contains(event.target) !== true) end();
    };
    const step = () => {
      const at = document.activeElement;
      if (box === null || !box.isConnected || Date.now() - begun > GIVE_UP_MS || (at instanceof HTMLCanvasElement && box.contains(at))) return end();
      const elsewhere = at !== null && at !== document.body && !box.contains(at);
      if (elsewhere && Date.now() - begun > CLOSING_MS) return end();
      if (box.querySelector("canvas") !== null) handle.current?.focus();
      // Until then on the table itself: a key pressed meanwhile must not reach the sheet's cell under it.
      else if (!box.contains(at)) box.querySelector<HTMLElement>("[data-name='table-object']")?.focus();
    };
    const timer = setInterval(step, 50);
    document.addEventListener("pointerdown", onPress, true);
    step();
    return () => {
      clearInterval(timer);
      document.removeEventListener("pointerdown", onPress, true);
    };
  }, [id, seq, handle]);
}
