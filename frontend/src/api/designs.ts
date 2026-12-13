import { getDbtGetChangeRequestQueryKey, getDbtListChangeRequestsQueryKey, getDbtGetGateQueryKey } from "@/api/generated/dbt/dbt";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ApiError, apiJson } from "@/api/client";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import type {
  DbtApproveDesignRequest, DbtCreateDesignCommentRequest, DbtCreateDesignRequest, DbtDesignCommentPage,
  DbtDesignDetailDto, DbtDesignExportDto, DbtDesignHistoryPage, DbtDesignListParams, DbtDesignPage,
  DbtRejectDesignRequest, DbtUpdateDesignRequest,
} from "@/api/designs.contract";

/**
 * TEMPORARY adapter over `apiJson` for the Designs API (see `designs.contract.ts`). Replace with the orval
 * hooks once the server publishes the operations; keep `designKeys` and `useDesignsAvailable`.
 */

export const designKeys = {
  all: (ws: string) => ["designs", ws] as const,
  available: (ws: string) => ["designs", ws, "available"] as const,
  list: (ws: string, project: string | undefined, params: DbtDesignListParams) => ["designs", ws, "list", project ?? "*", params] as const,
  detail: (ws: string, project: string, name: string) => ["designs", ws, "detail", project, name] as const,
  comments: (ws: string, project: string, name: string) => ["designs", ws, "comments", project, name] as const,
  history: (ws: string, project: string, name: string) => ["designs", ws, "history", project, name] as const,
};

const base = (ws: string) => `/ws/${encodeURIComponent(ws)}/dbt`;
const one = (ws: string, project: string, name: string) => `${base(ws)}/projects/${encodeURIComponent(project)}/designs/${encodeURIComponent(name)}`;

function qs(params: Record<string, unknown>): string {
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== "" && v !== false) sp.set(k, String(v));
  const s = sp.toString();
  return s ? `?${s}` : "";
}

const json = (body: unknown): RequestInit => ({ method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });

/**
 * The one switch that hides Designs. The feature is on only when the workspace-wide list answers 2xx for a
 * reader holding `dbt:design:read`. A 404 / 501 / 503 (server without the API, or Studio off), a 403, or any
 * other failure leaves it off, and every Designs surface falls back to what shipped before: the sidebar item
 * stays "Soon", the stepper step stays "soon", the CR page has no Design card, the routes are Not found.
 */
export function useDesignsAvailable(ws: string | undefined, enabled = true): boolean {
  const can = useWorkspacePermission();
  const allowed = can("dbt:design:read");
  const q = useQuery({
    queryKey: designKeys.available(ws ?? ""),
    queryFn: () => apiJson<DbtDesignPage>(`${base(ws!)}/designs?limit=1`),
    enabled: enabled && Boolean(ws) && allowed,
    retry: false,
    staleTime: 5 * 60_000,
    refetchOnWindowFocus: false,
  });
  return enabled && allowed && q.isSuccess;
}

export const isApiStatus = (e: unknown, status: number) => e instanceof ApiError && e.status === status;

export function useDesigns(ws: string, params: DbtDesignListParams, project?: string) {
  return useQuery({
    queryKey: designKeys.list(ws, project, params),
    queryFn: () =>
      apiJson<DbtDesignPage>(project ? `${base(ws)}/projects/${encodeURIComponent(project)}/designs${qs(params)}` : `${base(ws)}/designs${qs(params)}`),
    retry: false,
  });
}

export function useDesign(ws: string, project: string, name: string, revision?: number) {
  return useQuery({
    queryKey: [...designKeys.detail(ws, project, name), revision ?? "head"],
    queryFn: () => apiJson<DbtDesignDetailDto>(`${one(ws, project, name)}${qs({ revision })}`),
    retry: false,
  });
}

export function useDesignComments(ws: string, project: string, name: string) {
  return useQuery({
    queryKey: designKeys.comments(ws, project, name),
    queryFn: () => apiJson<DbtDesignCommentPage>(`${one(ws, project, name)}/comments`),
    retry: false,
  });
}

export function useDesignHistory(ws: string, project: string, name: string, enabled: boolean) {
  return useQuery({
    queryKey: designKeys.history(ws, project, name),
    queryFn: () => apiJson<DbtDesignHistoryPage>(`${one(ws, project, name)}/history`),
    enabled,
    retry: false,
  });
}

export function exportDesign(ws: string, project: string, name: string) {
  return apiJson<DbtDesignExportDto>(`${one(ws, project, name)}/export`);
}

/** Any write invalidates every Designs query of the workspace (FE-ACTION-2). */
function useInvalidating<V, R>(ws: string, fn: (v: V) => Promise<R>) {
  const qc = useQueryClient();
  return useMutation({ mutationFn: fn, onSuccess: () => qc.invalidateQueries({ queryKey: designKeys.all(ws) }) });
}

export type DesignAction = "submit" | "withdraw" | "reopen" | "approve" | "reject";

export const useCreateDesign = (ws: string, project: string) =>
  useInvalidating(ws, (body: DbtCreateDesignRequest) => apiJson<DbtDesignDetailDto>(`${base(ws)}/projects/${encodeURIComponent(project)}/designs`, json(body)));

export const useUpdateDesign = (ws: string, project: string, name: string) =>
  useInvalidating(ws, (body: DbtUpdateDesignRequest) =>
    apiJson<DbtDesignDetailDto>(one(ws, project, name), { ...json(body), method: "PUT" }));

export const useDeleteDesign = (ws: string, project: string, name: string) =>
  useInvalidating(ws, () => apiJson<void>(one(ws, project, name), { method: "DELETE" }));

export const useDesignAction = (ws: string, project: string, name: string) =>
  useInvalidating(ws, (v: { action: DesignAction; body?: DbtApproveDesignRequest | DbtRejectDesignRequest }) =>
    apiJson<DbtDesignDetailDto>(`${one(ws, project, name)}/${v.action}`, json(v.body ?? {})));

export const useCreateDesignComment = (ws: string, project: string, name: string) =>
  useInvalidating(ws, (body: DbtCreateDesignCommentRequest) => apiJson(`${one(ws, project, name)}/comments`, json(body)));

/** Link (`name`) or unlink (`null`) a design on a change request. The generated PATCH body has no `design` yet. */
export const useLinkDesign = (ws: string, project: string, n: number) => {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (design: string | null) =>
      apiJson(`${base(ws)}/projects/${encodeURIComponent(project)}/change-requests/${n}`, {
        method: "PATCH", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ design }),
      }),
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, project, n) }),
        qc.invalidateQueries({ queryKey: getDbtListChangeRequestsQueryKey(ws, project) }),
        qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, project, n) }),
        qc.invalidateQueries({ queryKey: designKeys.all(ws) }),
      ]),
  });
};
