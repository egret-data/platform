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
 * The capability source of a project: API `capabilities` flags when present, otherwise
 * today's engine-family fallback (old servers and project DTOs without flags).
 */
export type EngineCapabilities = {
  engine_kind?: string | null;
  capabilities?: Partial<DbtAdapterCapabilities> | null;
};

/** Whether Studio sessions (a personal schema) can run for this project. */
export function supportsPersonalSchema(source: EngineCapabilities): boolean {
  if (typeof source.capabilities?.personal_schema === "boolean") return source.capabilities.personal_schema;
  if (!source.engine_kind) return true;
  return source.engine_kind === "trino";
}

/** Whether write-audit-publish (safe publish) can run for this project. */
export function supportsWriteAuditPublish(source: EngineCapabilities): boolean {
  if (typeof source.capabilities?.write_audit_publish === "boolean") return source.capabilities.write_audit_publish;
  if (!source.engine_kind) return true;
  return source.engine_kind === "trino";
}

/** Whether the engine can run CI data diff for this project. */
export function supportsDataDiff(source: EngineCapabilities): boolean {
  if (typeof source.capabilities?.data_diff === "boolean") return source.capabilities.data_diff;
  if (!source.engine_kind) return true;
  return source.engine_kind === "trino" || source.engine_kind === "starrocks";
}

/** Whether the engine can run model preview for this project. */
export function supportsPreview(source: EngineCapabilities): boolean {
  if (typeof source.capabilities?.preview === "boolean") return source.capabilities.preview;
  if (!source.engine_kind) return true;
  return source.engine_kind === "trino" || source.engine_kind === "starrocks";
}
