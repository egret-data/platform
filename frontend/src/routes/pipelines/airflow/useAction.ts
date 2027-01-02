import { useCallback, useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ApiError } from "@/api/client";
import type { AirflowAction } from "./airflowRunTypes";
import { readAction, runsKey } from "./runsApi";

const ASK_MS = 2000;
const GIVE_UP_MS = 90_000;

const final = (a: AirflowAction | null) => a?.state === "done" || a?.state === "refused" || a?.state === "not_done";

function newId(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  // `randomUUID` exists only in a secure context; an installation served over http still needs an id.
  return "10000000-1000-4000-8000-100000000000".replace(/[018]/g, (c) =>
    (Number(c) ^ (crypto.getRandomValues(new Uint8Array(1))[0] & (15 >> (Number(c) / 4)))).toString(16),
  );
}

/** The answer to a write never came: only the action itself can say what happened. */
const lost = (id: string): AirflowAction => ({
  id, kind: "run", state: "sending", code: null, message: null, run: null,
  requested_by: { id: "", display_name: "" }, created_at: new Date().toISOString(), finished_at: null,
});

/**
 * One write and what became of it. The action id stays until the action has an end, so a second click or a
 * retry is the same action to the server; `reset` starts over (a new dialog, or "Run anyway").
 */
export function useAction(ws: string): {
  start(send: (actionId: string) => Promise<AirflowAction>): void;
  action: AirflowAction | null;
  error: ApiError | null;
  busy: boolean;
  reset(): void;
} {
  const client = useQueryClient();
  const [action, setAction] = useState<AirflowAction | null>(null);
  const [error, setError] = useState<ApiError | null>(null);
  const [sending, setSending] = useState(false);
  const [gaveUp, setGaveUp] = useState(false);
  const id = useRef<string | null>(null);
  const latest = useRef<AirflowAction | null>(null);
  const inFlight = useRef(false);
  const generation = useRef(0);
  const since = useRef(0);

  const take = useCallback(
    (next: AirflowAction) => {
      latest.current = next;
      setAction(next);
      if (final(next)) void client.invalidateQueries({ queryKey: runsKey(ws) });
    },
    [client, ws],
  );

  const reset = useCallback(() => {
    generation.current += 1;
    id.current = null;
    latest.current = null;
    inFlight.current = false;
    setAction(null);
    setError(null);
    setSending(false);
    setGaveUp(false);
  }, []);

  const start = useCallback(
    (send: (actionId: string) => Promise<AirflowAction>) => {
      const open = latest.current;
      if (inFlight.current || (open && !final(open) && Date.now() - since.current < GIVE_UP_MS)) return;
      if (final(open)) id.current = null;
      const actionId = (id.current ??= newId());
      const mine = generation.current;
      inFlight.current = true;
      since.current = Date.now();
      latest.current = null;
      setAction(null);
      setError(null);
      setGaveUp(false);
      setSending(true);
      send(actionId)
        .then((next) => mine === generation.current && take(next))
        .catch((e: unknown) => {
          if (mine !== generation.current) return;
          if (e instanceof ApiError && e.status < 500) {
            setError(e);
            void client.invalidateQueries({ queryKey: runsKey(ws) });
          } else take(lost(actionId));
        })
        .finally(() => {
          if (mine !== generation.current) return;
          inFlight.current = false;
          setSending(false);
        });
    },
    [client, take, ws],
  );

  const open = action !== null && !final(action);
  const openId = open ? action.id : null;

  useEffect(() => {
    if (!openId || gaveUp) return;
    const mine = generation.current;
    let reading = false;
    const timer = setInterval(async () => {
      const current = latest.current;
      if (!current) return;
      if (Date.now() - since.current >= GIVE_UP_MS) {
        clearInterval(timer);
        setGaveUp(true);
        take({ ...current, state: "unsure" });
        void client.invalidateQueries({ queryKey: runsKey(ws) });
        return;
      }
      if (reading) return;
      reading = true;
      try {
        const next = await readAction(ws, openId);
        if (mine === generation.current) take(next);
      } catch {
        // Asked again until the time is up.
      } finally {
        reading = false;
      }
    }, ASK_MS);
    return () => clearInterval(timer);
  }, [openId, gaveUp, ws, take, client]);

  return { start, action, error, busy: sending || (open && !gaveUp), reset };
}
