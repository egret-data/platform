/**
 * Legacy workflows are read-only (R1.5 PR8): the flow pages show flows, executions and triggers, and
 * the triggers keep their on/off switches, but there is no create, edit, save, version, run, delete or
 * restore of a flow. Pipelines are where new jobs are built. The editing code stays behind this one
 * switch (its tests turn it on) until it is removed with the engine UI in R2.
 */
export const LEGACY_FLOW_EDITING = false;
