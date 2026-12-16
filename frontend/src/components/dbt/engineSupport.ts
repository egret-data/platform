import type { DbtAdapterCapabilities } from "@/api/generated/model";

/** Connection engines a dbt project can bind to (CI, preview and data diff). */
export const DBT_SUPPORTED_ENGINES = ["trino", "starrocks"] as const;

export function isDbtSupportedEngine(engine: string): boolean {
  return (DBT_SUPPORTED_ENGINES as readonly string[]).includes(engine);
}

/** Human label of a connection's engine, used in the project form picker. */
export function engineLabel(engine: string): string {
  if (engine === "trino") return "Trino";
  if (engine === "starrocks") return "StarRocks";
  return engine;
}

/**
 * What the adapter can do for a project, as the API states it (`capabilities` of the project DTO
 * or of `test-connection`). A missing flag is a no: the screen hides or disables the feature
 * instead of guessing from the engine's name.
 */
type Capabilities = Partial<DbtAdapterCapabilities> | null | undefined;

/** Whether Studio sessions (a personal schema) can run for this project. */
export function supportsPersonalSchema(capabilities: Capabilities): boolean {
  return capabilities?.personal_schema === true;
}

/** Whether write-audit-publish (safe publish) can run for this project. */
export function supportsWriteAuditPublish(capabilities: Capabilities): boolean {
  return capabilities?.write_audit_publish === true;
}

/** Whether the engine can run CI data diff for this project. */
export function supportsDataDiff(capabilities: Capabilities): boolean {
  return capabilities?.data_diff === true;
}

/** Whether the engine can run model preview for this project. */
export function supportsPreview(capabilities: Capabilities): boolean {
  return capabilities?.preview === true;
}
