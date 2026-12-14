/**
 * Legacy workflows are read-only (R1.5 PR8): the flow pages show flows, executions and triggers, and
 * the triggers keep their on/off switches, but there is no create, edit, save, version, run, delete or
 * restore of a flow. Pipelines are where new jobs are built. The editing code stays behind this one
 * switch (its tests turn it on) until it is removed with the engine UI in R2.
 */
export const LEGACY_FLOW_EDITING = false;

/** The sentence a disabled write action gives while legacy workflows are read-only. */
export const LEGACY_READONLY_REASON = "Legacy workflows are read-only. Build new jobs as pipelines.";

/**
 * Closes a write action while editing is off, keeping the existing reason when it is already closed
 * and answering with {@link LEGACY_READONLY_REASON} otherwise. Actions that only stop work (Kill,
 * Unqueue) and the trigger switches do not go through this.
 */
export function legacyGate(e: { ok: true } | { ok: false; reason: string }): { ok: true } | { ok: false; reason: string } {
  return LEGACY_FLOW_EDITING ? e : { ok: false, reason: LEGACY_READONLY_REASON };
}
