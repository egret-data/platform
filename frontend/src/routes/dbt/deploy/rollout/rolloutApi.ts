/** TEMPORARY, with `rolloutTypes.ts`: hand-made hooks for routes the generated client does not have yet. */
import { useMutation, useQuery } from "@tanstack/react-query";
import { customInstance } from "@/api/mutator";
import { forwardOnly } from "./rolloutSteps";
import type { DbtRollout, DbtTryRef } from "./rolloutTypes";

const base = (ws: string, id: string) => `/api/ws/${encodeURIComponent(ws)}/dbt/projects/${encodeURIComponent(id)}`;

export const rolloutKey = (ws: string, id: string, release: string) => [`${base(ws, id)}/releases/${encodeURIComponent(release)}/rollout`] as const;

type Response<T> = { status: number; data: T };

/** A read that arrives late must not turn a step back. */
function keepSteps(old: unknown, next: unknown): unknown {
  const before = (old as Response<DbtRollout> | undefined)?.data;
  const after = next as Response<DbtRollout>;
  if (!before || after.status !== 200) return after;
  return {
    ...after,
    data: {
      ...after.data,
      environments: after.data.environments.map((env) => {
        const seen = before.environments.find((e) => e.deployment && e.deployment.id === env.deployment?.id)?.deployment;
        if (!seen || !env.deployment) return env;
        return { ...env, deployment: { ...env.deployment, steps: forwardOnly(seen.steps ?? [], env.deployment.steps ?? []) } };
      }),
    },
  };
}

const OPEN = ["pending_approval", "approved", "deploying"];

export function useRollout(ws: string, id: string, release: string) {
  return useQuery({
    queryKey: rolloutKey(ws, id, release),
    queryFn: ({ signal }) => customInstance<Response<DbtRollout>>(rolloutKey(ws, id, release)[0], { method: "GET", signal }),
    retry: false,
    structuralSharing: keepSteps,
    // Not while the tab is hidden (react-query's default), and not after an error answer such as 404.
    refetchInterval: (q) => {
      if (q.state.status === "error") return false;
      const envs = q.state.data?.data?.environments ?? [];
      return envs.some((e) => e.try || (e.deployment && OPEN.includes(e.deployment.status))) ? 3000 : 30_000;
    },
  });
}

export function useTry(ws: string, id: string, tryId: string | undefined) {
  const url = `${base(ws, id)}/tries/${encodeURIComponent(tryId ?? "")}`;
  return useQuery({
    queryKey: [url],
    enabled: !!tryId,
    retry: false,
    queryFn: ({ signal }) => customInstance<Response<DbtTryRef & { viewer_can: { stop: boolean } }>>(url, { method: "GET", signal }),
  });
}

export function useStopTry(ws: string, id: string) {
  return useMutation({
    mutationFn: (tryId: string) => customInstance<Response<unknown>>(`${base(ws, id)}/tries/${encodeURIComponent(tryId)}/stop`, { method: "POST" }),
  });
}
