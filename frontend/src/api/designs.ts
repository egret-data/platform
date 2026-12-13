import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  dbtApproveDesign, dbtCreateDesign, dbtCreateDesignComment, dbtDeleteDesign, dbtExportDesign, dbtListDesigns, dbtListProjectDesigns, dbtRejectDesign, dbtReopenDesign,
  dbtSubmitDesign, dbtUpdateChangeRequest, dbtUpdateDesign, dbtWithdrawDesign,
  getDbtGetChangeRequestQueryKey, getDbtGetGateQueryKey, getDbtListChangeRequestsQueryKey,
  useDbtGetDesign, useDbtListDesignComments, useDbtListDesignHistory, useDbtListDesigns,
} from "@/api/generated/dbt/dbt";
import type {
  DbtApproveDesignRequest, DbtCreateDesignCommentRequest, DbtCreateDesignRequest, DbtDesignCommentPage,
  DbtDesignDetailDto, DbtDesignExportDto, DbtDesignHistoryPage, DbtDesignPage, DbtListDesignsParams, DbtRejectDesignRequest,
  DbtUpdateDesignRequest,
} from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";

/**
 * Designs hooks over the generated client (FE-DATA-2). The wrappers keep the page code on plain DTOs: a 2xx
 * answer is unwrapped, anything else is thrown by the fetcher as an `ApiError`. `designKeys` is the key factory
 * the pages and the writes below share, so one invalidation reaches every Designs query of a workspace.
 */

export type DbtDesignListParams = DbtListDesignsParams;

export const designKeys = {
  all: (ws: string) => ["designs", ws] as const,
  available: (ws: string) => ["designs", ws, "available"] as const,
  list: (ws: string, project: string | undefined, params: DbtDesignListParams) => ["designs", ws, "list", project ?? "*", params] as const,
  detail: (ws: string, project: string, name: string) => ["designs", ws, "detail", project, name] as const,
  comments: (ws: string, project: string, name: string) => ["designs", ws, "comments", project, name] as const,
  history: (ws: string, project: string, name: string) => ["designs", ws, "history", project, name] as const,
};

const keep = { retry: false } as const;
const unwrap = <T,>(r: { data: unknown }) => r.data as T;

/**
 * The one switch that hides Designs. The feature is on only when the workspace-wide list answers 2xx for a
 * reader holding `dbt:design:read`. A 404 / 501 / 503 (server without the API, or Studio off), a 403, or any
 * other failure leaves it off, and every Designs surface falls back to what shipped before: the sidebar item
 * stays "Soon", the stepper step stays "soon", the CR page has no Design card, the routes are Not found.
 */
export function useDesignsAvailable(ws: string | undefined, enabled = true): boolean {
  const can = useWorkspacePermission();
  const allowed = can("dbt:design:read");
  const q = useDbtListDesigns(ws ?? "", { limit: 1 }, {
    query: {
      queryKey: designKeys.available(ws ?? "") as never,
      enabled: enabled && Boolean(ws) && allowed,
      retry: false,
      staleTime: 5 * 60_000,
      refetchOnWindowFocus: false,
    },
  });
  return enabled && allowed && q.isSuccess;
}

export const isApiStatus = (e: unknown, status: number) => e instanceof ApiError && e.status === status;

/** The workspace-wide list, or one project's list when `project` is set (the same key factory serves both). */
export function useDesigns(ws: string, params: DbtDesignListParams, project?: string) {
  return useQuery({
    queryKey: designKeys.list(ws, project, params),
    queryFn: async ({ signal }) => {
      if (project) {
        const { project: _p, ...rest } = params;
        return unwrap<DbtDesignPage>(await dbtListProjectDesigns(ws, project, rest, { signal }));
      }
      return unwrap<DbtDesignPage>(await dbtListDesigns(ws, params, { signal }));
    },
    retry: false,
  });
}

export function useDesign(ws: string, project: string, name: string, revision?: number) {
  return useDbtGetDesign(ws, project, name, revision === undefined ? undefined : { revision }, {
    query: { ...keep, queryKey: [...designKeys.detail(ws, project, name), revision ?? "head"] as never, select: unwrap<DbtDesignDetailDto> },
  });
}

export function useDesignComments(ws: string, project: string, name: string) {
  return useDbtListDesignComments(ws, project, name, undefined, {
    query: { ...keep, queryKey: designKeys.comments(ws, project, name) as never, select: unwrap<DbtDesignCommentPage> },
  });
}

export function useDesignHistory(ws: string, project: string, name: string, enabled: boolean) {
  return useDbtListDesignHistory(ws, project, name, undefined, {
    query: { ...keep, enabled, queryKey: designKeys.history(ws, project, name) as never, select: unwrap<DbtDesignHistoryPage> },
  });
}

/** The design as the file Studio commits (`docs/designs/<name>.md`): front matter and body. */
export async function exportDesign(ws: string, project: string, name: string): Promise<DbtDesignExportDto> {
  return unwrap<DbtDesignExportDto>(await dbtExportDesign(ws, project, name));
}

/** Any write invalidates every Designs query of the workspace (FE-ACTION-2). */
function useInvalidating<V, R>(ws: string, fn: (v: V) => Promise<R>) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: async (v: V) => {
      const r = await fn(v);
      return (r && typeof r === "object" && "data" in r ? (r as { data: unknown }).data : r) as never as DbtDesignDetailDto;
    },
    onSuccess: () => qc.invalidateQueries({ queryKey: designKeys.all(ws) }),
  });
}

export type DesignAction = "submit" | "withdraw" | "reopen" | "approve" | "reject";

export const useCreateDesign = (ws: string, project: string) =>
  useInvalidating(ws, (body: DbtCreateDesignRequest) => dbtCreateDesign(ws, project, body));

export const useUpdateDesign = (ws: string, project: string, name: string) =>
  useInvalidating(ws, (body: DbtUpdateDesignRequest) => dbtUpdateDesign(ws, project, name, body));

export const useDeleteDesign = (ws: string, project: string, name: string) =>
  useInvalidating(ws, () => dbtDeleteDesign(ws, project, name));

export const useDesignAction = (ws: string, project: string, name: string) =>
  useInvalidating(ws, (v: { action: DesignAction; body?: DbtApproveDesignRequest | DbtRejectDesignRequest }) => {
    switch (v.action) {
      case "submit": return dbtSubmitDesign(ws, project, name, {});
      case "withdraw": return dbtWithdrawDesign(ws, project, name, {});
      case "reopen": return dbtReopenDesign(ws, project, name, {});
      case "approve": return dbtApproveDesign(ws, project, name, (v.body ?? {}) as DbtApproveDesignRequest);
      case "reject": return dbtRejectDesign(ws, project, name, v.body as DbtRejectDesignRequest);
    }
  });

export const useCreateDesignComment = (ws: string, project: string, name: string) =>
  useInvalidating(ws, (body: DbtCreateDesignCommentRequest) => dbtCreateDesignComment(ws, project, name, body));

/** Link (`name`) or unlink (`null`) a design on a change request. */
export const useLinkDesign = (ws: string, project: string, n: number) => {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (design: string | null) => dbtUpdateChangeRequest(ws, project, n, { design }),
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, project, n) }),
        qc.invalidateQueries({ queryKey: getDbtListChangeRequestsQueryKey(ws, project) }),
        qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, project, n) }),
        qc.invalidateQueries({ queryKey: designKeys.all(ws) }),
      ]),
  });
};
