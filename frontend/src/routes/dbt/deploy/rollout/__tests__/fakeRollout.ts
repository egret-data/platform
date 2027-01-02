import type { DbtDeploymentDetailDto, DbtRollout, DbtRolloutEnvironment, DbtRolloutStep } from "@/api/generated/model";

export const T0 = Date.parse("2027-01-02T08:00:00Z");
export const at = (s: number) => new Date(T0 + s * 1000).toISOString();

export const step = (name: DbtRolloutStep["step"], state: DbtRolloutStep["state"], from: number, to: number | null = null, extra: Partial<DbtRolloutStep> = {}): DbtRolloutStep => ({
  step: name,
  state,
  started_at: at(from),
  finished_at: to === null ? null : at(to),
  code: null,
  done: 0,
  total: 0,
  waiting_for: [],
  ...extra,
});

export function deployment(over: Partial<DbtDeploymentDetailDto> = {}): DbtDeploymentDetailDto {
  return {
    id: "dep-8",
    environment_id: "env-prod",
    release_id: "rel-8",
    from_release_id: "rel-7",
    kind: "promote",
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

type Fake = { releases: Record<string, any>[]; environments: Record<string, any>[]; deployments: Record<string, any>[] };

/**
 * A fake in front of `FakeDbtServer` (which nobody edits): answers `GET releases/{r}` and its `rollout`
 * from the server's releases, environments and deployments, without Airflow. Call after `installFetch`.
 */
export function frontRollout(server: unknown, stub: (name: string, value: unknown) => void) {
  const state = server as Fake;
  const inner = globalThis.fetch;
  const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  stub("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input instanceof Request ? input.url : input);
    const m = /^(.*\/projects\/[^/]+)\/releases\/([^/?]+)(\/rollout)?$/.exec(url);
    if (!m || (init?.method ?? "GET") !== "GET") return inner(input, init);
    const [, project, releaseId, isRollout] = m;
    const release =
      state.releases.find((r) => r.id === releaseId) ??
      (state.deployments.some((d) => d.release_id === releaseId) ? { id: releaseId, label: releaseId, sha: "0".repeat(40), created_at: "2026-12-06T07:00:00Z" } : undefined);
    if (!release) return json(404, { error: "release not found", code: "not_found" });
    if (!isRollout) return json(200, { changelog: [], ...release });
    const first = await inner(`${project}/releases`, init);
    if (first.status !== 200) return first;
    // A seed that has a deployment and no environment still names one: the real answer lists every environment.
    const unseeded = state.deployments.filter((d) => !state.environments.some((e) => e.id === d.environment_id));
    const listed = [...state.environments, ...unseeded.map((d) => ({ id: d.environment_id, name: "prod", deployment_type: "production" }))];
    const environments = await Promise.all(
      listed.map(async (e: Record<string, any>) => {
        const dep = state.deployments.find((d) => d.environment_id === e.id && d.release_id === releaseId);
        // The server's fake can give two deployments one id; keep what says which one this is.
        const read = dep ? await (await inner(`${project}/deployments/${dep.id}`, init)).json() : null;
        const detail = dep ? { ...read, environment_id: dep.environment_id, release_id: dep.release_id, status: dep.status } : null;
        const now = state.releases.find((r) => r.id === e.release_id);
        return {
          environment_id: e.id,
          environment_name: e.name,
          deployment_type: e.deployment_type,
          airflow: false,
          release_now: now ? { id: now.id, label: now.label } : null,
          confirmed: null,
          deployment: detail,
          try: null,
        };
      }),
    );
    return json(200, { release_id: releaseId, previous_release: null, dag_check: null, environments, dags: [] });
  });
}
