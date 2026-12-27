import { useEffect, useRef, type RefObject } from "react";
import type { GridSelection } from "@glide-grid";
import type { ViewColumn } from "../../doc/docOps";
import type { CellSource } from "../source/CellSource";
import { copyPayload, planRange, CopyPayloadTooLarge, loadCopyGrid, peekCopyGrid, planCopy, COPY_MAX_CELLS, type CopyOutcome } from "./copySelection";
import type { EgretOrigin } from "./egretAttrs";

/** A copy that did not land: over the byte cap, or anything else as "failed". */
function copyRefusal(error: unknown): CopyOutcome {
  if (error instanceof CopyPayloadTooLarge) return { kind: "too_many_bytes", bytes: error.bytes, max: error.max };
  return { kind: "failed", error };
}

export interface DataCopyOptions {
  /** A copy is this grid's while the focus is in here. */
  frameRef: RefObject<HTMLElement | null>;
  selection: GridSelection | undefined;
  columns: readonly ViewColumn[];
  source: CellSource;
  /** Where the copy comes from, for a paste into a sheet. */
  origin?: Omit<EgretOrigin, "range" | "inputs">;
  onCopy?: (outcome: CopyOutcome) => void;
}

/** Ctrl+C on a grid over a source's rows: a data tab, or a table inside a sheet. */
export function useDataCopy({ frameRef, selection, columns, source, origin, onCopy }: DataCopyOptions): void {
  // Ctrl+C on the grid: count first and refuse over the cap at once; cached rows go straight into the event's
  // clipboard, anything else is fetched a window at a time and written through the async clipboard. That write
  // starts inside the event with Promise values, so Firefox and Safari still see the user's keypress; where a
  // ClipboardItem takes no Promise, the rows load first and the write may be refused ("failed").
  const copyAbortRef = useRef<AbortController | null>(null);
  useEffect(() => {
    const handler = (event: ClipboardEvent) => {
      const frame = frameRef.current;
      if (frame === null || !frame.contains(document.activeElement)) return;
      const current = selection;
      if (current === undefined) return;
      const total = source.rowCount();
      if (total === null) {
        if (current.current === undefined && current.rows.length === 0 && current.columns.length === 0) return;
        event.preventDefault();
        onCopy?.({ kind: "no_row_count" });
        return;
      }
      const plan = planCopy(current, columns.length, total);
      if (plan === null || plan.cells === 0) return;
      event.preventDefault();
      if (plan.cells > COPY_MAX_CELLS) {
        onCopy?.({ kind: "too_large", cells: plan.cells, max: COPY_MAX_CELLS });
        return;
      }
      const from = origin === undefined ? undefined : { ...origin, range: planRange(plan) };
      const cached = peekCopyGrid(plan, source, columns);
      if (cached !== null && event.clipboardData != null) {
        let payload: { text: string; html: string };
        try {
          payload = copyPayload(cached, undefined, undefined, from);
        } catch (error) {
          onCopy?.(copyRefusal(error));
          return;
        }
        event.clipboardData.setData("text/plain", payload.text);
        event.clipboardData.setData("text/html", payload.html);
        onCopy?.({ kind: "copied", cells: plan.cells });
        return;
      }
      // A newer Ctrl+C replaces a running one: its loading stops and it never reports.
      copyAbortRef.current?.abort();
      const controller = new AbortController();
      copyAbortRef.current = controller;
      const live = () => copyAbortRef.current === controller && !controller.signal.aborted;
      onCopy?.({ kind: "copying", cells: plan.cells });
      const payloadP = (cached !== null ? Promise.resolve(cached) : loadCopyGrid(plan, source, columns, controller.signal)).then(grid =>
        copyPayload(grid, undefined, undefined, from),
      );
      payloadP.catch(() => {});
      let writeP: Promise<void> | null = null;
      if (typeof ClipboardItem !== "undefined" && typeof navigator.clipboard?.write === "function") {
        const blob = (type: "text/plain" | "text/html") => {
          const p = payloadP.then(payload => new Blob([type === "text/plain" ? payload.text : payload.html], { type }));
          p.catch(() => {});
          return p;
        };
        let item: ClipboardItem | null;
        try {
          item = new ClipboardItem({ "text/plain": blob("text/plain"), "text/html": blob("text/html") });
        } catch {
          item = null; // no Promise values here: load first, write after
        }
        if (item !== null) writeP = navigator.clipboard.write([item]);
      }
      const written =
        writeP ??
        payloadP.then(async payload => {
          if (!live()) return;
          if (typeof ClipboardItem !== "undefined" && typeof navigator.clipboard?.write === "function") {
            await navigator.clipboard.write([
              new ClipboardItem({
                "text/plain": new Blob([payload.text], { type: "text/plain" }),
                "text/html": new Blob([payload.html], { type: "text/html" }),
              }),
            ]);
          } else {
            await navigator.clipboard.writeText(payload.text);
          }
        });
      Promise.all([payloadP, written]).then(
        () => {
          if (live()) onCopy?.({ kind: "copied", cells: plan.cells });
        },
        (error: unknown) => {
          if (live()) onCopy?.(copyRefusal(error));
        },
      );
    };
    window.addEventListener("copy", handler);
    return () => window.removeEventListener("copy", handler);
  }, [frameRef, columns, origin, selection, onCopy, source]);
  // A copy still loading stops when the session changes or the grid goes away.
  useEffect(
    () => () => {
      copyAbortRef.current?.abort();
      copyAbortRef.current = null;
    },
    [source],
  );
}
