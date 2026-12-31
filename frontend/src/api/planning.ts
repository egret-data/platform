import { keepPreviousData, useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import {
  dbtIssueTimeline,
  dbtListIssues,
  useDbtCreateBranch,
  useDbtRemoveBranch,
  useDbtCreateComment,
  useDbtCreateIssue,
  useDbtCreateLabel,
  useDbtCreateMilestone,
  useDbtDeleteComment,
  useDbtDeleteIssue,
  useDbtDeleteLabel,
  useDbtDeleteMilestone,
  useDbtGetBoard,
  useDbtGetIssue,
  useDbtLinkPullRequest,
  useDbtListIssues,
  useDbtListLabels,
  useDbtListMilestones,
  useDbtListPeople,
  useDbtUnlinkPullRequest,
  useDbtUpdateBoard,
  useDbtUpdateComment,
  useDbtUpdateIssue,
  useDbtUpdateLabel,
  useDbtUpdateMilestone,
} from "@/api/generated/dbt/dbt";
import type {
  DbtPlanningBoard,
  DbtPlanningIssueDetail,
  DbtPlanningIssuePage,
  DbtPlanningLabel,
  DbtPlanningLabelList,
  DbtPlanningMilestoneList,
  DbtPlanningMilestoneState,
  DbtPlanningPersonList,
  DbtPlanningTimelinePage,
} from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";

/** Query keys of the planning API, one factory for all its endpoints (FE-DATA-2). */
export const planningKeys = {
  all: (ws: string) => ["planning", ws] as const,
  available: (ws: string) => ["planning", ws, "available"] as const,
  issues: (ws: string, q: string) => ["planning", ws, "issues", q] as const,
  issue: (ws: string, n: number) => ["planning", ws, "issue", n] as const,
  timeline: (ws: string, n: number) => ["planning", ws, "timeline", n] as const,
  boardRoot: (ws: string) => ["planning", ws, "board"] as const,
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

/** One issue's detail, description, parent, children and viewer flags. */
export function usePlanningIssue(ws: string, n: number, enabled = true) {
  return useDbtGetIssue(ws, n, {
    query: {
      ...keep,
      enabled,
      queryKey: planningKeys.issue(ws, n) as never,
      select: unwrap<DbtPlanningIssueDetail>,
    },
  });
}

/** The workspace board: its name and four columns; the issue page reads the name. */
export function usePlanningBoard(
  ws: string,
  q = "",
  enabled = true,
  live?: { dragging: () => boolean },
) {
  return useDbtGetBoard(ws, q ? { q } : undefined, {
    query: {
      ...keep,
      enabled,
      queryKey: planningKeys.board(ws, q) as never,
      select: unwrap<DbtPlanningBoard>,
      placeholderData: (previousData, previousQuery) =>
        previousQuery && (previousQuery.queryKey as readonly unknown[])[1] === ws
          ? keepPreviousData(previousData)
          : undefined,
      ...(live
        ? {
            refetchOnWindowFocus: () => !live.dragging(),
            refetchInterval: () =>
              live.dragging() || document.visibilityState !== "visible" ? false : 30_000,
          }
        : {}),
    },
  });
}

/** Rename the board; `null` resets it to the workspace's name. */
export function useRenamePlanningBoard(ws: string) {
  const qc = useQueryClient();
  return useDbtUpdateBoard({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export function usePlanningUpdateLabel(ws: string) {
  const qc = useQueryClient();
  return useDbtUpdateLabel({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export function usePlanningDeleteLabel(ws: string) {
  const qc = useQueryClient();
  return useDbtDeleteLabel({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export function usePlanningCreateMilestone(ws: string) {
  const qc = useQueryClient();
  return useDbtCreateMilestone({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export function usePlanningUpdateMilestone(ws: string) {
  const qc = useQueryClient();
  return useDbtUpdateMilestone({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export function usePlanningDeleteMilestone(ws: string) {
  const qc = useQueryClient();
  return useDbtDeleteMilestone({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

/** Update an issue; the cached detail takes the server's answer and the workspace queries refresh. */
export function useUpdatePlanningIssue(ws: string) {
  const qc = useQueryClient();
  return useDbtUpdateIssue({
    mutation: {
      onSuccess: (response) => {
        const updated = (response as { data?: DbtPlanningIssueDetail }).data;
        if (updated && typeof updated === "object" && "number" in updated) {
          qc.setQueryData(planningKeys.issue(ws, updated.number), { status: 200, data: updated });
        }
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

/** One issue's timeline: comments and events, oldest first, page by page. */
export function usePlanningTimeline(ws: string, n: number, enabled = true) {
  return useInfiniteQuery({
    queryKey: planningKeys.timeline(ws, n),
    queryFn: async ({ pageParam, signal }) => {
      const res = await dbtIssueTimeline(ws, n, { cursor: pageParam, limit: 25 }, { signal });
      return (res as { data: DbtPlanningTimelinePage }).data;
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    enabled,
    retry: false,
  });
}

export function usePlanningCreateComment(ws: string) {
  const qc = useQueryClient();
  return useDbtCreateComment({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export function usePlanningUpdateComment(ws: string) {
  const qc = useQueryClient();
  return useDbtUpdateComment({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export function usePlanningDeleteComment(ws: string) {
  const qc = useQueryClient();
  return useDbtDeleteComment({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export function usePlanningDeleteIssue(ws: string) {
  const qc = useQueryClient();
  return useDbtDeleteIssue({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

/** Create a branch for an issue; the caller's await ends once the issue shows it. */
export function usePlanningCreateBranch(ws: string) {
  const qc = useQueryClient();
  return useDbtCreateBranch({
    mutation: { onSuccess: () => qc.invalidateQueries({ queryKey: planningKeys.all(ws) }) },
  });
}

/** Take a branch off an issue. A refusal also refreshes: the branch may be gone already. */
export function usePlanningRemoveBranch(ws: string) {
  const qc = useQueryClient();
  return useDbtRemoveBranch({
    mutation: { onSettled: () => qc.invalidateQueries({ queryKey: planningKeys.all(ws) }) },
  });
}

/** Link a pull request to an issue; the server's issue detail takes the cache and every planning query refreshes. */
export function usePlanningLinkPullRequest(ws: string) {
  const qc = useQueryClient();
  return useDbtLinkPullRequest({
    mutation: {
      onSuccess: (response) => {
        const updated = (response as { data?: DbtPlanningIssueDetail }).data;
        if (updated && typeof updated === "object" && "number" in updated) {
          qc.setQueryData(planningKeys.issue(ws, updated.number), { status: 200, data: updated });
        }
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

/** Unlink a pull request from an issue; every planning query of the workspace refreshes (both pages' caches). */
export function usePlanningUnlinkPullRequest(ws: string) {
  const qc = useQueryClient();
  return useDbtUnlinkPullRequest({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

/** Create a label from the issue's label picker. */
export function useCreatePlanningLabel(ws: string) {
  const qc = useQueryClient();
  return useDbtCreateLabel({
    mutation: {
      onSuccess: () => {
        void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
      },
    },
  });
}

export type CreatedIssue = DbtPlanningIssueDetail;
export type CreatedLabel = DbtPlanningLabel;
