/**
 * The contract of the scheduled-job routes (plan A6 wave 1, section "API"), written by hand until the server has
 * them. Task 4b generates the client from `openapi.json`; this file is deleted then and the generated types and
 * functions take its place. The names follow what orval will write.
 */
import { customInstance } from "@/api/mutator";

export interface DbtJobValues {
  name: string;
  all_models: boolean;
  select: string;
  exclude: string;
  cron: string;
  timezone: string;
  retries: number;
  tests: boolean;
}

export interface DbtJobRefusal {
  code: string;
  message: string;
}

export interface DbtJobPerson {
  id: string;
  display_name: string;
}

export interface DbtJobTellOptions {
  allowed: boolean;
  refusal: DbtJobRefusal | null;
  slack: boolean;
  /** At most 10, the caller first when no name was searched for. */
  people: DbtJobPerson[];
}

export interface DbtJobOptions {
  available: boolean;
  refusal: DbtJobRefusal | null;
  owner: string;
  dags_folder: string;
  /** The mapped ones, staging first; empty: none yet. */
  environments: { id: string; name: string; deployment_type: string }[];
  pull_requests: boolean;
  can_write_files: boolean | null;
  tell: DbtJobTellOptions;
}

export interface DbtJobIssue {
  field: string;
  code: string;
  entry: string | null;
  message: string;
}

export interface DbtJobPreview {
  path: string;
  text: string | null;
  values: DbtJobValues | null;
  issues: DbtJobIssue[];
  next_starts: string[];
  clock_changes: boolean;
}

export type DbtJobTell = { kind: "nobody" } | { kind: "person"; user_id: string } | { kind: "slack"; channel: string };

export interface DbtCreateJobChangeRequest {
  request_id: string;
  action: "create";
  name: string;
  values: DbtJobValues;
  file_sha: null;
  change_request: null;
  tell?: DbtJobTell;
}

/** The part of the 202 answer the form reads; the rest is for the page of the change (task 10b). */
export interface DbtJobChange {
  id: string;
  name: string;
  state: string;
}

const base = (ws: string, projectId: string) =>
  `/api/ws/${encodeURIComponent(ws)}/dbt/projects/${encodeURIComponent(projectId)}`;

export const dbtGetJobOptions = (ws: string, projectId: string, person?: string) =>
  customInstance<{ status: 200; data: DbtJobOptions }>(
    `${base(ws, projectId)}/scheduled-job-options${person ? `?person=${encodeURIComponent(person)}` : ""}`,
    { method: "GET" },
  );

export const dbtRenderScheduledJob = (ws: string, projectId: string, values: DbtJobValues) =>
  customInstance<{ status: 200; data: DbtJobPreview }>(`${base(ws, projectId)}/scheduled-jobs/render`, {
    method: "POST",
    body: JSON.stringify({ values, owner: null }),
  });

export const dbtCreateJobChange = (ws: string, projectId: string, request: DbtCreateJobChangeRequest) =>
  customInstance<{ status: 202; data: DbtJobChange }>(`${base(ws, projectId)}/scheduled-job-changes`, {
    method: "POST",
    body: JSON.stringify(request),
  });
