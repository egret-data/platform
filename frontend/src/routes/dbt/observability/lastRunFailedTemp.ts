import type { DbtHealthPartitionRow } from "@/api/generated/model";

/**
 * TEMPORARY (#1182): the server contract is agreed but not in openapi.json yet, so the generated
 * `DbtHealthPartitionRow` has no `last_run_failed`. After the backend lands and `npm run gen:api` is run,
 * delete this file and import `DbtHealthLastRunFailed` from "@/api/generated/model"; `PartitionRowWithLastRun`
 * becomes `DbtHealthPartitionRow`.
 */
export interface DbtHealthLastRunFailed {
  run_id: string;
  status: "error" | "timed_out";
  finished_at: string;
  error_short?: string | null;
}

export type PartitionRowWithLastRun = DbtHealthPartitionRow & { last_run_failed?: DbtHealthLastRunFailed | null };
