/**
 * Legacy workflows are read-only (R1.5 PR8): the flow pages show flows, executions and triggers, and
 * the triggers keep their on/off switches, but there is no create, edit, save, version, run, delete or
 * restore of a flow. Pipelines are where new jobs are built.
 */

/** The sentence a disabled write action gives while legacy workflows are read-only. */
export const LEGACY_READONLY_REASON = "Legacy workflows are read-only. Build new jobs as pipelines.";
