import { keepPreviousData, useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import {
  dbtListIssues,
  useDbtCreateIssue,
  useDbtListIssues,
  useDbtListLabels,
  useDbtListMilestones,
  useDbtListPeople,
} from "@/api/generated/dbt/dbt";
import type {
  DbtPlanningIssueDetail,
  DbtPlanningIssuePage,
  DbtPlanningLabelList,
  DbtPlanningMilestoneList,
  DbtPlanningMilestoneState,
  DbtPlanningPersonList,
} from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";

/** Query keys of the planning API, one factory for all its endpoints (FE-DATA-2). */
export const planningKeys = {
  all: (ws: string) => ["planning", ws] as const,
  available: (ws: string) => ["planning", ws, "available"] as const,
  issues: (ws: string, q: string) => ["planning", ws, "issues", q] as const,
  issue: (ws: string, n: number) => ["planning", ws, "issue", n] as const,
  timeline: (ws: string, n: number) => ["planning", ws, "timeline", n] as const,
  board: (ws: string, q: string) => ["planning", ws, "board", q] as const,
  labels: (ws: string) => ["planning", ws, "labels"] as const,
  milestones: (ws: string, state: DbtPlanningMilestoneState) => ["planning", ws, "milestones", state] as const,
  people: (ws: string, q: string) => ["planning", ws, "people", q] as const,
  ofPullRequest: (ws: string, project: string, cr: number) =>
    ["planning", ws, "pull-request", project, cr] as const,
};

const keep = { retry: false } as const;
const unwrap = <T,>(r: { data: unknown }) => r.data as T;

/**
 * The one switch that hides planning until the server has its API: on only when a
 * tiny list answers 2xx for a reader with `dbt:plan:read`. A 501, 404 or 503 (and
 * every other failure) leaves it off; the menu entry stays hidden until then.
 */
export function usePlanningAvailable(ws: string | undefined, enabled = true): boolean {
  const can = useWorkspacePermission();
  const allowed = can("dbt:plan:read");
  const q = useDbtListIssues(ws ?? "", { limit: 1 }, {
    query: {
      queryKey: planningKeys.available(ws ?? "") as never,
      enabled: enabled && Boolean(ws) && allowed,
      retry: false,
      staleTime: 5 * 60_000,
      refetchOnWindowFocus: false,
    },
  });
  return enabled && allowed && q.isSuccess;
}

/** The issues of the search text, 25 per page with "Show more". */
export function usePlanningIssues(ws: string, q: string, enabled = true) {
  return useInfiniteQuery({
    queryKey: planningKeys.issues(ws, q),
    queryFn: async ({ pageParam, signal }) => {
      // The generated fetcher is called directly because paging needs a cursor per request (FE-DATA-2).
      const res = await dbtListIssues(ws, { q, cursor: pageParam, limit: 25 }, { signal });
      return (res as { data: DbtPlanningIssuePage }).data;
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    enabled,
    retry: false,
    placeholderData: (previousData, previousQuery) =>
      previousQuery && (previousQuery.queryKey as readonly unknown[])[1] === ws
        ? keepPreviousData(previousData)
        : undefined,
  });
}

export function usePlanningLabels(ws: string, enabled = true) {
  return useDbtListLabels(ws, {
    query: {
      ...keep,
      enabled,
      queryKey: planningKeys.labels(ws) as never,
      select: unwrap<DbtPlanningLabelList>,
    },
  });
}

export function usePlanningMilestones(ws: string, state: DbtPlanningMilestoneState = "all", enabled = true) {
  return useDbtListMilestones(ws, { state }, {
    query: {
      ...keep,
      enabled,
      queryKey: planningKeys.milestones(ws, state) as never,
      select: unwrap<DbtPlanningMilestoneList>,
    },
  });
}

export function usePlanningPeople(ws: string, q = "", enabled = true) {
  return useDbtListPeople(ws, q ? { q } : {}, {
    query: {
      ...keep,
      enabled,
      queryKey: planningKeys.people(ws, q) as never,
      select: unwrap<DbtPlanningPersonList>,
    },
  });
}

/** Create an issue; the lists of the workspace are invalidated before the page opens it. */
export function useCreatePlanningIssue(ws: string) {
  const qc = useQueryClient();
  return useDbtCreateIssue({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export type CreatedIssue = DbtPlanningIssueDetail;
