import type { QueryClient } from "@tanstack/react-query";

import { getAirflowGetInstanceQueryKey, getAirflowListInstancesQueryKey } from "@/api/generated/airflow/airflow";
import type { AirflowInstance } from "@/api/generated/model";
import { useAuth } from "@/auth/useAuth";
import { errorStatus } from "@/lib/httpStatus";
import { isCreating } from "./airflowTexts";

const FAST_MS = 3_000;
const SLOW_MS = 30_000;

type Watched = Pick<AirflowInstance, "phase"> & Partial<Pick<AirflowInstance, "generation" | "observed_generation">>;

// The workspace list sends no generations, only the phase.
const isChanging = (i: Watched) =>
  isCreating(i.phase) || i.phase === "stopping" || i.phase === "deleting" || i.phase === "degraded" || (i.generation ?? 0) > (i.observed_generation ?? 0);

/** How soon to read again: fast while something changes, never once the instance is gone. */
export function refreshInterval(instances: readonly Watched[], error?: unknown): number | false {
  if (errorStatus(error) === 404) return false;
  return instances.some(isChanging) ? FAST_MS : SLOW_MS;
}

export function useAirflowCan() {
  const { me } = useAuth();
  return (perm: "airflow:manage" | "airflow:delete") =>
    !!me && (me.platform_roles.includes("platform_admin") || me.permissions.includes(perm));
}

export function invalidateAirflow(qc: QueryClient, id?: string) {
  void qc.invalidateQueries({ queryKey: getAirflowListInstancesQueryKey() });
  if (id) void qc.invalidateQueries({ queryKey: getAirflowGetInstanceQueryKey(id) });
}
