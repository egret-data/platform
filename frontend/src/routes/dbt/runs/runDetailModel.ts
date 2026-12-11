import type { DbtRerunBlock, DbtRunDto, DbtRunFailed, DbtRunFailKind, DbtRunStepDto } from "@/api/generated/model";

/** A run of a pipeline (P4.4); job runs keep the page they had. */
export const isPipelineRun = (r: DbtRunDto): boolean => r.kind === "pipeline";

const FAIL_TITLE: Record<DbtRunFailKind, (f: DbtRunFailed) => string> = {
  model: (f) => (f.model ? `Model ${f.model} failed` : "A model failed"),
  test: (f) => (f.model ? `Test ${f.model} failed` : "A test failed"),
  asset_timeout: () => "Waited too long for an upstream asset",
  pool_timeout: () => "Waited too long for a free slot in the pool",
  infra: () => "The run broke before dbt could finish",
  timeout: () => "The run took too long and was stopped",
};

export const failedTitle = (f: DbtRunFailed): string => FAIL_TITLE[f.kind](f);

/** `Step build_marts · models/marts/fct_revenue.sql:14` */
export function failedWhere(f: DbtRunFailed): string {
  const step = f.step_label || f.step_id;
  const file = f.file ? (f.line ? `${f.file}:${f.line}` : f.file) : "";
  return [step ? `Step ${step}` : "", file].filter(Boolean).join(" · ");
}

/** Failures a rerun from the failed model can help with; the others need the whole run again. */
export const canRetryFromFailed = (f: DbtRunFailed | null | undefined): boolean => !f || f.kind === "model" || f.kind === "test";

const BLOCK_TEXT: Record<DbtRerunBlock, string> = {
  not_failed: "Only a run that failed can be rerun.",
  release_not_active: "The environment has moved to another release since this run.",
  artifact_expired: "The results of this run were deleted, so it cannot continue from the failed model.",
  running: "This run is still going.",
};
export const rerunBlockText = (b: DbtRerunBlock | null | undefined): string => (b ? BLOCK_TEXT[b] : "");

/** What a step is called: a pipeline step by its label, a job step by its command. */
export const stepTitle = (s: DbtRunStepDto): string => s.label || s.step_id || s.command;

export function varsText(vars: Record<string, unknown> | undefined): string[] {
  return Object.entries(vars ?? {}).map(([k, v]) => `${k} = ${typeof v === "string" ? v : JSON.stringify(v)}`);
}
