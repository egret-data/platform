import type { EditState } from "./types";

/** 409 codes that mean the lease, not the version (spec §9.4). */
export const LEASE_CODES = ["edit_locked", "edit_lost"] as const;
export type LeaseCode = (typeof LEASE_CODES)[number];

export function leaseCode(error: unknown): LeaseCode | null {
  const code = (error as { status?: number; code?: string } | null)?.code;
  return (error as { status?: number } | null)?.status === 409 && (LEASE_CODES as readonly string[]).includes(code ?? "") ? (code as LeaseCode) : null;
}

/** The `EditState` a 409 `edit_locked` / `edit_lost` carries in `details.state`, or null. */
export function stateOf(body: unknown): EditState | null {
  const state = (body as { details?: { state?: unknown } | null } | null | undefined)?.details?.state;
  return typeof state === "object" && state !== null && "status" in state && "can" in state ? (state as EditState) : null;
}

/** `details.applied` of a 409 `version_conflict`: the refused write is the last one the server accepted, so it already landed. */
export function appliedOf(body: unknown): boolean {
  return (body as { details?: { applied?: unknown } | null } | null | undefined)?.details?.applied === true;
}
