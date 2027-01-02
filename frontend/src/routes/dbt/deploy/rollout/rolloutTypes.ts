/**
 * TEMPORARY: the shapes of the plan's "API" section, until the client of the contract is generated.
 * Delete this file then and import the generated types; nothing here is to stay.
 */
import type { DbtDeploymentDetailDto as Detail, DbtUserRef } from "@/api/generated/model";

export interface DbtReleaseRef {
  id: string;
  label: string;
}

export interface DbtTryRef {
  id: string;
  dag_id: string;
  commit: string;
  started_by: DbtUserRef | null;
  since: string;
}

export interface DbtRolloutStep {
  step: string;
  state: string;
  started_at: string;
  finished_at: string | null;
  code: string | null;
  done?: number | null;
  total?: number | null;
  waiting_for?: string[] | null;
}

export type DbtDeploymentDetailDto = Detail & {
  steps?: DbtRolloutStep[];
  confirm_until?: string | null;
  confirm_seconds?: number | null;
  waits_for_try?: DbtTryRef | null;
  failure?: { code: string; message: string } | null;
};

export interface DbtRolloutEnvironment {
  environment_id: string;
  environment_name: string;
  deployment_type: string;
  airflow: boolean;
  release_now: DbtReleaseRef | null;
  confirmed: boolean | null;
  deployment: DbtDeploymentDetailDto | null;
  try: DbtTryRef | null;
}

export interface DbtRolloutDag {
  dag_id: string;
  change: string | null;
  environments: { environment_id: string; state: string }[];
}

export interface DbtRollout {
  release_id: string;
  previous_release: DbtReleaseRef | null;
  dag_check: { id: string; state: string; seconds: number | null } | null;
  environments: DbtRolloutEnvironment[];
  dags: DbtRolloutDag[];
}
