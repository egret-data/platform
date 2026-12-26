import { useEffect, useMemo, useRef, useSyncExternalStore } from "react";
import type { EditState } from "@/api/generated/model";
import { createLeaseClient, type LeaseClient } from "./client";
import { OPEN_GATE, type LeaseGate } from "./gate";
import { LeaseController, type LeaseSnapshot } from "./leaseController";

export interface UseEditLeaseOptions {
  ws: string;
  id: string;
  /** This tab's id, in memory only: a duplicated tab makes its own. */
  clientId: string;
  /** The last `EditState` the live view heard. */
  live: EditState | null;
  /** Commit the open cell editor, send the queued ops, save the document; true when nothing is left unsent. */
  flushAll: () => Promise<boolean>;
  /** Bring the workbook up to this revision (before typing is accepted after a grant). */
  syncTo: (rev: number) => Promise<void>;
  /** Nothing unsent and no open cell editor. */
  isQuiet: () => boolean;
  /** Tests pass a fake. */
  client?: LeaseClient;
}

export interface EditLease extends LeaseSnapshot {
  gate: LeaseGate;
  ensure: () => Promise<boolean>;
  done: () => Promise<void>;
  takeOver: () => Promise<void>;
  ask: () => Promise<void>;
  cancelAsk: () => Promise<void>;
  answer: (request: string, give: boolean) => Promise<void>;
  moveHere: () => Promise<void>;
  dismissNotice: () => void;
}

/** This tab's edit lease (spec §4, §10): the controller bound to the screen, the live view and the page's lifecycle. */
export function useEditLease(options: UseEditLeaseOptions): EditLease {
  const { ws, id, clientId, live, client } = options;
  const controller = useMemo(
    () =>
      new LeaseController({
        client: client ?? createLeaseClient(ws, id, clientId),
        flushAll: async () => true,
        syncTo: async () => undefined,
        isQuiet: () => false,
        isHidden: () => document.visibilityState === "hidden",
      }),
    [ws, id, clientId, client],
  );
  const { flushAll, syncTo, isQuiet } = options;
  useEffect(() => controller.bind({ flushAll, syncTo, isQuiet }), [controller, flushAll, syncTo, isQuiet]);
  const snapshot = useSyncExternalStore(controller.subscribe, controller.getSnapshot);

  useEffect(() => controller.setLive(live), [controller, live]);
  useEffect(() => {
    controller.activate();
    const input = () => controller.noteInput();
    const leave = () => controller.leave();
    const seen = () => controller.noteSeen();
    const visibility = () => controller.visibilityChanged();
    window.addEventListener("keydown", input, true);
    window.addEventListener("pointerdown", input, true);
    window.addEventListener("paste", input, true);
    window.addEventListener("wheel", seen, { capture: true, passive: true });
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("pagehide", leave);
    return () => {
      window.removeEventListener("keydown", input, true);
      window.removeEventListener("pointerdown", input, true);
      window.removeEventListener("paste", input, true);
      window.removeEventListener("wheel", seen, true);
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("pagehide", leave);
      controller.dispose();
    };
  }, [controller]);

  return useMemo(
    () => ({
      ...snapshot,
      gate: controller,
      ensure: controller.ensure,
      done: controller.done,
      takeOver: controller.takeOver,
      ask: controller.ask,
      cancelAsk: controller.cancelAsk,
      answer: controller.answer,
      moveHere: controller.moveHere,
      dismissNotice: controller.dismissNotice,
    }),
    [snapshot, controller],
  );
}

/**
 * A gate that exists before the lease does (the editor and the ops are built first and the lease needs them to save):
 * it forwards to whatever `bind` last got, and is "no lease" until then.
 */
export function useGateProxy(): { gate: LeaseGate; bind: (to: LeaseGate) => void } {
  const target = useRef<LeaseGate>(OPEN_GATE);
  return useMemo(
    () => ({
      gate: {
        ensure: () => target.current.ensure(),
        blocked: () => target.current.blocked(),
        refusal: () => target.current.refusal(),
        lost: () => target.current.lost?.() === true,
        headers: (owner, slot) => target.current.headers(owner, slot),
        settle: owner => target.current.settle(owner),
        refused: (code, body) => target.current.refused(code, body),
      },
      bind: to => {
        target.current = to;
      },
    }),
    [],
  );
}
