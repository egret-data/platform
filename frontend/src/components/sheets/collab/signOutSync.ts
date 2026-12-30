// S5 §5.1: signing out clears the kept edits, in this tab and in every other tab of the same browser. `sessionStorage` is
// per tab, so a sign-out in tab 2 reaches tab 1 through a broadcast channel. A tab that heard it keeps nothing more until
// somebody signs in again, so a write that fails with 401 afterwards cannot put the old user's typing back.
import { clearAllUnsent } from "./unsentStore";
import { clearAllPlanDrafts } from "@/routes/pipelines/planning/planDrafts";

const CHANNEL = "egret:sheets:sign-out";

let signedOut = false;
const listeners = new Set<() => void>();
let channel: BroadcastChannel | null = null;
/** Tells this tab's own message from another tab's: a channel object also hears what other objects of its tab post. */
const SELF = Math.random().toString(36).slice(2);

function heard(): void {
  signedOut = true;
  clearAllUnsent();
  clearAllPlanDrafts();
  for (const listener of [...listeners]) listener();
}

function listen(): void {
  if (channel !== null || typeof BroadcastChannel === "undefined") return;
  try {
    channel = new BroadcastChannel(CHANNEL);
    channel.onmessage = event => {
      const data = event.data as { type?: unknown; from?: unknown } | null;
      if (data?.type === "sign-out" && data.from !== SELF) heard();
    };
  } catch {
    channel = null;
  }
}

/** This tab signed out: clear what it kept, and tell the other tabs. */
export function announceSignOut(): void {
  heard();
  if (typeof BroadcastChannel === "undefined") return;
  try {
    const out = new BroadcastChannel(CHANNEL);
    out.postMessage({ type: "sign-out", from: SELF });
    out.close();
  } catch {
    // No channel: the other tabs find out with their next request, and a different user never reads this user's key.
  }
}

/** True from a sign-out until the next sign-in: nothing is kept meanwhile. */
export function isSignedOut(): boolean {
  return signedOut;
}

/** Somebody signed in in this tab: keeping is allowed again. */
export function noteSignedIn(): void {
  signedOut = false;
}

/** Runs `listener` when a sign-out happens here or in another tab; returns the way to stop. */
export function onSignOut(listener: () => void): () => void {
  listen();
  listeners.add(listener);
  return () => void listeners.delete(listener);
}
