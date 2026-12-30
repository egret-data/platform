import { useEffect, useRef, useState } from "react";
import { apiFetch } from "@/api/client";
import { later, planRefresh, type Shown } from "./liveRefresh";
import { createLiveConnection, parseEditState, type LiveMode } from "./liveStream";
import { createRefreshControl, type RefreshKind } from "./refreshControl";
import type { EditsEvent as LiveEditsEvent, PresenceEvent, ResyncEvent as LiveResyncEvent } from "@/api/generated/model";
import type { EditState, LiveEvent } from "./types";

/** What a screen callback answers: the read is done, or the reader is busy (own unsaved work) and it will be asked again soon. */
export type RefreshResult = "done" | "busy";

export interface UseWorkbookLiveOptions {
  /** Off until the workbook is on screen; the hook then asks nothing. */
  enabled?: boolean;
  /** What the screen shows now (the workbook revision of the last read, and the active tab's kind). */
  getShown: () => Pick<Shown, "rev" | "layout_rev" | "doc_rev" | "tabKind">;
  /** Re-read the visible cells of the open sheet tab; `rev` is the revision they are of then, or older. */
  onCells: (rev: number) => Promise<RefreshResult>;
  /** Read the active sheet tab again quietly (refresh point moved), keeping scroll, selection, editor and pending text. */
  onRefresh?: () => Promise<RefreshResult>;
  /** Load the workbook again and open the active tab again. */
  onReopen: () => Promise<RefreshResult>;
  /** The server answered 401: the person is signed out. The screen takes the app's signed-out path (the `me` query). */
  onUnauthorized?: () => void;
  /** Somebody else's change was saved, on any sheet: what the open tab does not show may have moved too. */
  onNews?: () => void;
  /** A comment changed somewhere (the empty `comments` event, spec §9.3): the comments are read again. */
  onComments?: () => void;
  /** Edited together or not (`EditState.mode`): the presence store follows this synchronously, before presence events. */
  onPresenceMode?: (coedit: boolean) => void;
  /** Someone's presence event, only where the workbook is edited together (`mode` is `coedit`). */
  onPresence?: (event: PresenceEvent) => void;
  /** One write's steps (`edits` event), edited together only. */
  onEdits?: (event: LiveEditsEvent) => void;
  /** The steps in between are not to be had: read the workbook again. */
  onResync?: (event: LiveResyncEvent) => void;
  /** The stream connected (`hello`), also after a reconnect: what waited goes again. */
  onHello?: () => void;
  /** Edited together: the rev to replay steps after on the next stream connection; null when off. */
  from?: () => number | null;
  /** Tests pass a fake; the screen uses the app's `apiFetch`. */
  fetcher?: (path: string, init?: RequestInit) => Promise<Response>;
}

export interface WorkbookLive {
  /** The last `EditState` heard (`hello`, `state`, or a poll); null before the first, or when the server has no live view. */
  state: EditState | null;
  live: LiveMode;
  /** The stream ended for good: access taken away, or the workbook trashed. The screen shows a message and drops its cells. */
  closed: "revoked" | "trashed" | null;
}

const BUSY_RETRY_MS = 1000;

/**
 * The live view of one open workbook (spec §6): keeps the stream (or the poll that replaces it), turns each event into a
 * read of this reader's own routes through `planRefresh`, and paces the reads. The stream never carries a value, so a reader
 * only ever shows what its own `cells/read` returned. A 501 or 404 leaves it `off` with nothing shown and no retry.
 */
export function useWorkbookLive(ws: string, id: string, client: string, options: UseWorkbookLiveOptions): WorkbookLive {
  const { enabled = true, fetcher = apiFetch } = options;
  const [state, setState] = useState<EditState | null>(null);
  const [live, setLive] = useState<LiveMode>("off");
  const [closed, setClosed] = useState<WorkbookLive["closed"]>(null);
  const optionsRef = useRef(options);
  useEffect(() => {
    optionsRef.current = options;
  });

  useEffect(() => {
    if (!enabled || ws === "" || id === "") return;
    // The screen's own `layout_rev` and `doc_rev` (from the workbook it read or saved) are the baseline for the first event.
    const first = optionsRef.current.getShown();
    const known = { rev: 0, layout_rev: first.layout_rev, doc_rev: first.doc_rev, refresh_point_at: null as string | null };
    const asked = { rev: 0, layout_rev: first.layout_rev, doc_rev: first.doc_rev, refresh_point_at: null as string | null };
    let minMs = 1000;
    let gone = false;
    /** The newest revision the screen was told of. The first event only says where the workbook is. */
    let told: number | null = null;
    /** The last `EditState.mode` heard: presence events are used only while it is `coedit`. */
    let coedit = false;
    const base = `/v1/ws/${encodeURIComponent(ws)}/sheets/${encodeURIComponent(id)}`;
    let stateAsk = 0;
    let askEditState: () => void = () => undefined;
    const control = createRefreshControl({
      minMs: () => minMs,
      run: async (kind: RefreshKind) => {
        const target = { ...asked };
        const o = optionsRef.current;
        // The event of this person's own save can come before the save's answer, which then brings the screen to that very state.
        // Loading the workbook again would show nothing new and forget what Undo knows.
        const covered = kind === "reopen" && target.rev <= o.getShown().rev && !later(target.refresh_point_at, known.refresh_point_at);
        const result = covered ? "done" : await (kind === "reopen" ? o.onReopen() : kind === "refresh" ? (o.onRefresh?.() ?? o.onCells(target.rev)) : o.onCells(target.rev));
        if (gone) return;
        if (result === "busy") {
          setTimeout(() => {
            if (!gone) control.request(kind);
          }, BUSY_RETRY_MS);
          return;
        }
        known.rev = Math.max(known.rev, target.rev);
        known.layout_rev = Math.max(known.layout_rev, target.layout_rev);
        known.doc_rev = Math.max(known.doc_rev, target.doc_rev);
        known.refresh_point_at = target.refresh_point_at ?? known.refresh_point_at;
      },
    });

    const handle = (event: LiveEvent) => {
      if (event.event === "hello" || event.event === "state") {
        stateAsk += 1;
        setState(event.data);
        minMs = event.data.refresh_min_ms || minMs;
        coedit = event.data.mode === "coedit";
        optionsRef.current.onPresenceMode?.(coedit);
        if (event.event === "hello" && coedit) optionsRef.current.onHello?.();
      } else if (event.event === "edits") {
        optionsRef.current.onEdits?.(event.data);
        return;
      } else if (event.event === "resync") {
        if (event.data.reason === "mode") {
          askEditState();
          return;
        }
        optionsRef.current.onResync?.(event.data);
        return;
      } else if (event.event === "rev") {
        setState(s => (s === null ? s : { ...s, ...event.data }));
        minMs = event.data.refresh_min_ms || minMs;
      } else if (event.event === "refresh") setState(s => (s === null ? s : { ...s, refresh_point_at: event.data.refresh_point_at }));
      else if (event.event === "comments") optionsRef.current.onComments?.();
      else if (event.event === "presence") {
        if (coedit) optionsRef.current.onPresence?.(event.data);
        return;
      } else if (event.event === "trashed" || event.event === "revoked") {
        control.dispose();
        setClosed(event.event);
        return;
      }
      const shown = optionsRef.current.getShown();
      const plan = planRefresh(event, { ...shown, rev: Math.max(shown.rev, known.rev), layout_rev: Math.max(shown.layout_rev, known.layout_rev), doc_rev: Math.max(shown.doc_rev, known.doc_rev), refresh_point_at: known.refresh_point_at });
      const numbers = event.event === "hello" || event.event === "state" || event.event === "rev" ? event.data : null;
      if (numbers !== null) {
        const seen = Math.max(told ?? 0, shown.rev);
        if (numbers.rev > seen && (told !== null || shown.rev > 0)) optionsRef.current.onNews?.();
        told = Math.max(seen, numbers.rev);
        asked.rev = Math.max(asked.rev, numbers.rev);
        asked.layout_rev = Math.max(asked.layout_rev, numbers.layout_rev);
        asked.doc_rev = Math.max(asked.doc_rev, numbers.doc_rev);
        if (plan === "none") {
          // A state already shown: its numbers become the baseline, and nothing is read.
          known.layout_rev = Math.max(known.layout_rev, numbers.layout_rev);
          known.doc_rev = Math.max(known.doc_rev, numbers.doc_rev);
        }
      }
      if (event.event === "refresh" && event.data.refresh_point_at !== null) asked.refresh_point_at = event.data.refresh_point_at;
      if (plan !== "none") control.request(plan);
    };

    askEditState = () => {
      const seq = ++stateAsk;
      void (async () => {
        try {
          const res = await fetcher(`${base}/edit?client=${encodeURIComponent(client)}`);
          const next = parseEditState(await res.json());
          if (gone || seq !== stateAsk || next === null) return;
          handle({ event: "state", data: next });
        } catch {
          // The stream or the poll brings the state again when the connection returns.
        }
      })();
    };

    const connection = createLiveConnection({
      base,
      client,
      from: () => optionsRef.current.from?.() ?? null,
      fetcher,
      onEvent: handle,
      onMode: setLive,
      onUnauthorized: () => optionsRef.current.onUnauthorized?.(),
      isHidden: () => document.visibilityState === "hidden",
    });
    const onVisibility = () => connection.visibilityChanged();
    const onInput = () => connection.input();
    document.addEventListener("visibilitychange", onVisibility);
    for (const type of ["pointerdown", "keydown", "wheel"] as const) document.addEventListener(type, onInput, { passive: true });
    connection.start();
    return () => {
      gone = true;
      connection.stop();
      control.dispose();
      document.removeEventListener("visibilitychange", onVisibility);
      for (const type of ["pointerdown", "keydown", "wheel"] as const) document.removeEventListener(type, onInput);
      if (coedit) optionsRef.current.onPresenceMode?.(false);
    };
  }, [enabled, ws, id, client, fetcher]);

  return { state, live, closed };
}
