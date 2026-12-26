import { useCallback, useEffect, useRef, useState } from "react";
import { sheetsOpenTab, sheetsPreviewExtract } from "@/api/generated/sheets/sheets";
import type { ExtractPreview, SheetColumnMeta } from "@/api/generated/model";
import { retryMovedOn } from "../grid/sheet/readRetry";
import { isSessionExpired } from "../grid/sheet/sheetOpsErrors";
import type { ApplyOpsResponse, ExtractOp } from "../grid/sheet/types";
import { isReviewChanged, isUnanswered } from "./extractErrors";
import { opOf, type ExtractAsk } from "./extractModel";

/** Sends one extract op, once (`SheetOps.once`). */
export type RunExtract = (op: ExtractOp) => Promise<ApplyOpsResponse>;

interface Opened {
  object: string;
  session: string | null;
  columns: readonly SheetColumnMeta[];
}

interface Answer {
  /** The question it answers; another one on screen makes it stale. */
  key: string;
  preview: ExtractPreview | null;
  error: unknown;
  opened: Opened | null;
}

export interface Extract {
  /** The answer to exactly what the dialog asks now; null while it is being read. */
  preview: ExtractPreview | null;
  /** Why the preview was refused. */
  previewError: unknown;
  /** Why the last write was refused; it stays until the person asks something else or sends again. */
  applyError: unknown;
  sending: boolean;
  /** The write ended without an answer: it may have landed, so it is not offered again. */
  unanswered: boolean;
  /** The columns' titles as the table's session names them. */
  columns: readonly SheetColumnMeta[];
  apply: (keepLink: boolean) => Promise<ApplyOpsResponse | null>;
}

/** A typed target is asked for once the typing pauses. */
const PAUSE_MS = 250;

/**
 * The preview of an extract and its one write. The table is opened in a session of its own, so the numbers do not depend on what the
 * table on screen has loaded. `ask` null: nothing to ask (the target is not a cell yet). A refused write is never sent again here:
 * the preview is read again and the person decides.
 */
export function useExtract({ ws, workbookId, tab, ask, known, run }: { ws: string; workbookId: string; tab: string; ask: ExtractAsk | null; known: boolean; run: RunExtract }): Extract {
  const [round, setRound] = useState(0);
  const key = ask === null ? null : JSON.stringify([round, ask.mode, ask.object, ask.at, ask.header, ask.link?.id ?? null]);
  const [answer, setAnswer] = useState<Answer | null>(null);
  const [refusal, setRefusal] = useState<{ error: unknown; question: string } | null>(null);
  const [sending, setSending] = useState(false);
  const opened = useRef<Opened | null>(null);
  const latest = useRef({ ask, known });
  useEffect(() => {
    latest.current = { ask, known };
  });

  const first = useRef(true);
  useEffect(() => {
    if (key === null) return;
    const { ask, known } = latest.current;
    if (ask === null) return;
    const ctl = new AbortController();
    const { signal } = ctl;
    const open = async (): Promise<Opened | null> => {
      // The table of a linked block can be gone: there is nothing to open, and the preview says so.
      if (!known) return null;
      if (opened.current?.object === ask.object) return opened.current;
      const reply = await retryMovedOn(() => sheetsOpenTab(ws, workbookId, ask.object, { signal }), signal);
      if (reply.status !== 200) throw new Error("The table did not open");
      const next = { object: ask.object, session: reply.data.session ?? null, columns: reply.data.columns };
      if (!signal.aborted) opened.current = next;
      return next;
    };
    const read = async () => {
      let session: Opened | null = null;
      const question = async () => {
        session = await open();
        const body = { object: ask.object, source_session: session?.session ?? null, mode: ask.mode, at: ask.at, header: ask.header, extract_id: ask.link?.id ?? null };
        // The generated fetcher: a question about this moment, never cached as a query (FE-DATA-2 exception).
        const reply = await retryMovedOn(() => sheetsPreviewExtract(ws, workbookId, tab, body, { signal }), signal);
        if (reply.status !== 200) throw new Error("The preview did not arrive");
        return reply.data;
      };
      try {
        let preview: ExtractPreview;
        try {
          preview = await question();
        } catch (error) {
          if (!isSessionExpired(error) || signal.aborted) throw error;
          opened.current = null;
          preview = await question();
        }
        if (!signal.aborted) setAnswer({ key, preview, error: null, opened: session });
      } catch (error) {
        if (!signal.aborted) setAnswer({ key, preview: null, error, opened: session });
      }
    };
    const wait = first.current ? 0 : PAUSE_MS;
    first.current = false;
    const timer = setTimeout(() => void read(), wait);
    return () => {
      clearTimeout(timer);
      ctl.abort();
    };
  }, [ws, workbookId, tab, key]);

  const current = answer !== null && answer.key === key ? answer : null;
  // A refusal answers the question it was sent for: the same cell, table and header, whatever round it is.
  const question = ask === null ? null : JSON.stringify([ask.object, ask.at, ask.header]);
  const applyError = refusal !== null && refusal.question === question ? refusal.error : null;
  const unanswered = applyError !== null && isUnanswered(applyError);

  const busy = useRef(false);
  const apply = useCallback(
    async (keepLink: boolean): Promise<ApplyOpsResponse | null> => {
      if (busy.current || ask === null || question === null || current === null || current.preview === null || unanswered) return null;
      busy.current = true;
      setSending(true);
      setRefusal(null);
      try {
        return await run(opOf(ask, current.preview, current.opened?.session ?? null, keepLink));
      } catch (error) {
        setRefusal({ error, question });
        if (isSessionExpired(error)) opened.current = null;
        // What was reviewed may be out of date: read again, and reviewed again when the masks changed.
        if (!isUnanswered(error) || isReviewChanged(error)) setRound(n => n + 1);
        return null;
      } finally {
        busy.current = false;
        setSending(false);
      }
    },
    [ask, question, current, unanswered, run],
  );

  return { preview: current?.preview ?? null, previewError: current?.error ?? null, applyError, sending, unanswered, columns: current?.opened?.columns ?? answer?.opened?.columns ?? [], apply };
}
