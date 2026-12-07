import { useQuery } from "@tanstack/react-query";
import { apiFetch } from "@/api/client";
import { getDbtRunArtifactUrl } from "@/api/generated/dbt/dbt";

/** One JSON artifact of a run, fetched with the session's credentials. A finished run's artifact never changes. */
export function useRunArtifact(ws: string, projectId: string, runId: string | undefined, name: string) {
  return useQuery({
    queryKey: ["dbt", ws, "artifact", projectId, runId, name],
    enabled: !!runId,
    retry: false,
    staleTime: Infinity,
    queryFn: async (): Promise<unknown> => {
      const res = await apiFetch(getDbtRunArtifactUrl(ws, projectId, runId ?? "", name).replace(/^\/api/, ""));
      return res.json();
    },
  });
}
