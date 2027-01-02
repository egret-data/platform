import { useDbtDbtGetRollout, type dbtDbtGetRolloutResponse } from "@/api/generated/dbt/dbt";
import { isFinalReadError } from "@/components/dbt/dbtErrors";
import { forwardOnly } from "./rolloutSteps";

/** A read that arrives late must not turn a step back. */
function keepSteps(old: unknown, next: unknown): unknown {
  const seenBefore = old as dbtDbtGetRolloutResponse | undefined;
  const after = next as dbtDbtGetRolloutResponse;
  if (seenBefore?.status !== 200 || after.status !== 200) return after;
  return {
    ...after,
    data: {
      ...after.data,
      environments: after.data.environments.map((env) => {
        const seen = seenBefore.data.environments.find((e) => e.deployment && e.deployment.id === env.deployment?.id)?.deployment;
        if (!seen || !env.deployment) return env;
        return { ...env, deployment: { ...env.deployment, steps: forwardOnly(seen.steps ?? [], env.deployment.steps ?? []) } };
      }),
    },
  };
}

const OPEN = ["pending_approval", "approved", "deploying"];
const AFTER_ERROR_MS = 10_000;

/** The rollout of a release, read again while something in it moves. */
export function useLiveRollout(ws: string, id: string, release: string) {
  return useDbtDbtGetRollout(ws, id, release, {
    query: {
      retry: false,
      structuralSharing: keepSteps,
      // Not while the tab is hidden (react-query's default). A failed read is tried again, unless the answer is 403 or 404.
      refetchInterval: (q) => {
        if (q.state.status === "error") return isFinalReadError(q.state.error) ? false : AFTER_ERROR_MS;
        const envs = q.state.data?.status === 200 ? q.state.data.data.environments : [];
        return envs.some((e) => e.try || (e.deployment && OPEN.includes(e.deployment.status))) ? 3000 : 30_000;
      },
    },
  });
}
