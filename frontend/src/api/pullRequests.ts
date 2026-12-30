import { keepPreviousData, useInfiniteQuery, type QueryClient } from "@tanstack/react-query";
import { dbtListPullRequests, getDbtListPullRequestsQueryKey, useDbtListPullRequests } from "@/api/generated/dbt/dbt";
import type { DbtPullRequestPage } from "@/api/generated/model";

/** Every list and count of the workspace's pull requests starts with this key. */
export const invalidatePullRequests = (qc: QueryClient, ws: string) =>
  qc.invalidateQueries({ queryKey: getDbtListPullRequestsQueryKey(ws) });

/** The pull requests of the workspace for one search, 25 per page with "Show more". */
export function usePullRequests(ws: string, q: string, enabled = true) {
  return useInfiniteQuery({
    queryKey: [...getDbtListPullRequestsQueryKey(ws), q],
    queryFn: async ({ pageParam, signal }) => {
      // The generated fetcher is called directly because paging needs a cursor per request (FE-DATA-2).
      const res = await dbtListPullRequests(ws, { q, cursor: pageParam, limit: 25 }, { signal });
      return (res as { data: DbtPullRequestPage }).data;
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    enabled,
    retry: false,
    // Another page may have merged or closed one since the last visit.
    staleTime: 0,
    placeholderData: (previousData, previousQuery) =>
      previousQuery && (previousQuery.queryKey as readonly unknown[])[0] === getDbtListPullRequestsQueryKey(ws)[0]
        ? keepPreviousData(previousData)
        : undefined,
  });
}

/** How many pull requests of the workspace are open; `undefined` while loading or refused. */
export function useOpenPullRequestCount(ws: string): number | undefined {
  const q = useDbtListPullRequests(ws, { q: "is:open", limit: 1 }, { query: { retry: false, staleTime: 30_000 } });
  return q.data?.status === 200 ? q.data.data.open : undefined;
}
