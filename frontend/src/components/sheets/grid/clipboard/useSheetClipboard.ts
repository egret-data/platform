import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { marqueeRegion, reduceMarquee, type Marquee, type MarqueeEvent } from "../sheet/marquee";
import type { CellOp, CellRange } from "../sheet/types";
import { COPY_MAX_CELLS, CopyPayloadTooLarge, sheetCopyGrid, sheetCopyPayload, type SheetCopySource } from "./copySelection";
import type { EgretOrigin } from "./egretAttrs";
import { crossedBy, notCopiedText, withoutTables, type Covered } from "../../objects/mixedCopy";
import { DATA_TAB_PASTE_NOTICE, pasteNoticeText, planPaste } from "./pasteParse";

/** Decision O2: the data-tab paste notice is said once per browser. */
const NOTICE_SEEN_KEY = "egret.sheets.dataTabPasteNoticeSeen";

export interface SheetClipboardNotice {
  tone: "status" | "alert";
  text: string;
}

export interface UseSheetClipboardOptions {
  ws: string;
  workbookId: string;
  tab: string;
  canWrite: boolean;
  source: SheetCopySource & { ensure(offset: number, limit: number, signal?: AbortSignal): Promise<void> };
  frameRef: RefObject<HTMLElement | null>;
  /** True while a cell editor is open: the editor's own text copy and paste win. */
  editing: boolean;
  /** The selection Ctrl+C copies and a paste starts at. */
  range: () => CellRange;
  /** False when the grid refused the ops (they reach into a pivot): nothing was pasted. */
  send: (ops: CellOp[]) => boolean | void;
  /** After a paste: select what it wrote. */
  onPasted?: (dst: CellRange) => void;
  /** The tables over the cells: a copy across one takes the cells around it. */
  covered?: () => readonly Covered[];
}

function seenNotice(): boolean {
  try {
    return window.localStorage.getItem(NOTICE_SEEN_KEY) === "1";
  } catch {
    return false;
  }
}

function markNoticeSeen(): void {
  try {
    window.localStorage.setItem(NOTICE_SEEN_KEY, "1");
  } catch {
    // private mode: the notice may show again next time
  }
}

async function writeClipboard(payload: { text: string; html: string }): Promise<void> {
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
}

/**
 * Copy, cut and paste for a sheet tab (plan F5): Ctrl+C/X write TSV + Excel HTML with the Egret origin and draw the
 * marquee; a paste becomes `copy`/`move`/`set_range` ops through `planPaste`; Ctrl+Shift+V pastes values only.
 */
export function useSheetClipboard(options: UseSheetClipboardOptions) {
  const optionsRef = useRef(options);
  useEffect(() => {
    optionsRef.current = options;
  });
  const [marquee, setMarquee] = useState<Marquee>(null);
  const marqueeRef = useRef<Marquee>(null);
  const [notice, setNotice] = useState<SheetClipboardNotice | null>(null);
  const valuesOnly = useRef(false);

  const dispatch = useCallback((event: MarqueeEvent) => {
    const next = reduceMarquee(marqueeRef.current, event);
    marqueeRef.current = next;
    setMarquee(next);
  }, []);

  useEffect(() => {
    const owns = () => {
      const { frameRef, editing } = optionsRef.current;
      const frame = frameRef.current;
      const active = document.activeElement;
      // A table, pivot or chart over the cells has the focus: what is copied or pasted there is not about the cells under the selection.
      return !editing && frame !== null && frame.contains(active) && active?.closest("[data-object-id]") == null;
    };

    const onCopy = (kind: "copy" | "cut") => (event: ClipboardEvent) => {
      if (!owns()) return;
      const { ws, workbookId, tab, source, range: rangeOf, canWrite, covered } = optionsRef.current;
      if (kind === "cut" && !canWrite) return;
      const range = rangeOf();
      event.preventDefault();
      const cells = (range.r1 - range.r0 + 1) * (range.c1 - range.c0 + 1);
      if (cells > COPY_MAX_CELLS) {
        const max = COPY_MAX_CELLS.toLocaleString("en-US");
        setNotice({ tone: "alert", text: `This selection has ${cells.toLocaleString("en-US")} cells. Copy takes up to ${max}: select fewer cells.` });
        return;
      }
      const crossed = crossedBy(range, covered?.() ?? []);
      const left = notCopiedText(crossed);
      const done: SheetClipboardNotice | null = left === null ? null : { tone: "status", text: left };
      const build = () => {
        const read = sheetCopyGrid(withoutTables(source, crossed), range);
        if (read === null) return null;
        const origin: EgretOrigin = { ws, workbook: workbookId, tab, kind: "sheet", range, inputs: read.inputs };
        return sheetCopyPayload(read.grid, origin);
      };
      const refuse = (error: unknown) =>
        setNotice({
          tone: "alert",
          text: error instanceof CopyPayloadTooLarge ? "This selection is too large to copy as text: select fewer cells." : "Failed to copy the selection.",
        });
      try {
        const payload = build();
        if (payload !== null && event.clipboardData != null) {
          event.clipboardData.setData("text/plain", payload.text);
          event.clipboardData.setData("text/html", payload.html);
          setNotice(done);
          dispatch({ type: kind, tab, range });
          return;
        }
      } catch (error) {
        refuse(error);
        return;
      }
      setNotice({ tone: "status", text: "Copying…" });
      void source
        .ensure(range.r0, range.r1 - range.r0 + 1)
        .then(async () => {
          const payload = build();
          if (payload === null) throw new Error("rows did not load");
          await writeClipboard(payload);
          setNotice(done);
          dispatch({ type: kind, tab, range });
        })
        .catch(refuse);
    };

    const onPaste = (event: ClipboardEvent) => {
      if (!owns()) return;
      const { ws, workbookId, tab, canWrite, range, send, onPasted } = optionsRef.current;
      if (!canWrite || event.clipboardData == null) return;
      event.preventDefault();
      const only = valuesOnly.current;
      valuesOnly.current = false;
      const cut = marqueeRef.current?.kind === "cut" ? { tab: marqueeRef.current.tab, range: marqueeRef.current.range } : null;
      const plan = planPaste(
        { html: event.clipboardData.getData("text/html"), text: event.clipboardData.getData("text/plain") },
        { target: { ws, workbook: workbookId }, tab, selection: range(), valuesOnly: only, cut },
      );
      if (plan.kind !== "ops") {
        const text = pasteNoticeText(plan);
        setNotice(text === null ? null : { tone: "alert", text });
        return;
      }
      if (send(plan.ops) === false) return;
      if (plan.usedCut) dispatch({ type: "escape" });
      else dispatch({ type: "pasted" });
      if (plan.fromDataTab !== null && !seenNotice()) {
        markNoticeSeen();
        setNotice({ tone: "status", text: DATA_TAB_PASTE_NOTICE });
      } else setNotice(null);
      onPasted?.(plan.dst);
    };

    const copy = onCopy("copy");
    const cutHandler = onCopy("cut");
    window.addEventListener("copy", copy);
    window.addEventListener("cut", cutHandler);
    window.addEventListener("paste", onPaste);
    return () => {
      window.removeEventListener("copy", copy);
      window.removeEventListener("cut", cutHandler);
      window.removeEventListener("paste", onPaste);
    };
  }, [dispatch]);

  /**
   * Keys the clipboard owns, given the keymap action a key press matched; true when the key was used. The paste keys
   * (edit.paste, edit.paste-values) only note which one it was: the browser's paste event does the work.
   */
  const onKey = useCallback(
    (event: { key: string }, id: string | null) => {
      if (id === "edit.paste" || id === "edit.paste-values") {
        valuesOnly.current = id === "edit.paste-values";
        return false;
      }
      if (event.key === "Escape" && marqueeRef.current !== null) {
        dispatch({ type: "escape" });
        return true;
      }
      return false;
    },
    [dispatch],
  );

  const edited = useCallback(() => {
    if (marqueeRef.current !== null) dispatch({ type: "edited" });
  }, [dispatch]);

  return {
    marquee,
    region: (color: string) => marqueeRegion(marquee, options.tab, color),
    notice,
    dismissNotice: () => setNotice(null),
    onKey,
    edited,
  };
}
