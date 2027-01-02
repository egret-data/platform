import type { DbtDeploymentDetailDto, DbtRollout, DbtRolloutEnvironment, DbtRolloutStep } from "../rolloutTypes";

export const T0 = Date.parse("2027-01-02T08:00:00Z");
export const at = (s: number) => new Date(T0 + s * 1000).toISOString();

export const step = (name: string, state: string, from: number, to: number | null = null, extra: Partial<DbtRolloutStep> = {}): DbtRolloutStep => ({
  step: name,
  state,
  started_at: at(from),
  finished_at: to === null ? null : at(to),
  code: null,
  ...extra,
});

export function deployment(over: Partial<DbtDeploymentDetailDto> = {}): DbtDeploymentDetailDto {
  return {
    id: "dep-8",
    environment_id: "env-prod",
    release_id: "rel-8",
    from_release_id: "rel-7",
    kind: "deploy",
    status: "deploying",
    required_approvals: 0,
    viewer_can: { approve: false, reject: false, cancel: false },
    updated_at: at(0),
    timeline: { requested_at: at(0), requested_by: "u-linh", approvals: [] },
    steps: [],
    confirm_seconds: 60,
    ...over,
  };
}

export function environment(over: Partial<DbtRolloutEnvironment> = {}): DbtRolloutEnvironment {
  return {
    environment_id: "env-prod",
    environment_name: "production",
    deployment_type: "production",
    airflow: true,
    release_now: { id: "rel-7", label: "r7" },
    confirmed: true,
    deployment: deployment(),
    try: null,
    ...over,
  };
}

export function rollout(over: Partial<DbtRollout> = {}): DbtRollout {
  return {
    release_id: "rel-8",
    previous_release: { id: "rel-7", label: "r7" },
    dag_check: { id: "chk-1", state: "passed", seconds: 11 },
    environments: [environment()],
    dags: [{ dag_id: "daily_sales", change: "new", environments: [{ environment_id: "env-prod", state: "waiting" }] }],
    ...over,
  };
}
