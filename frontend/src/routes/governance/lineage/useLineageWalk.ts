import { useCallback, useMemo, useState } from "react";
import { useQueries, type UseQueryResult } from "@tanstack/react-query";
import {
  getControlPlaneGovernanceObjectLineageQueryOptions,
  type controlPlaneGovernanceObjectLineage,
} from "@/api/generated/control-plane-governance/control-plane-governance";
import type { ErrorBody, ObjectLineage } from "@/api/generated/model";
import { MAX_LOADED, nodeKey, type NodeRef } from "@/routes/governance/lineage/lineageGraph";

export type NodeRead =
  | { state: "loading" }
  | { state: "error"; error: unknown }
  | { state: "done" };

/**
 * Reads the starting object and every object the reader expanded, one
 * `GET /governance/lineage/{id}` each, through the query cache: the same
 * object is never read twice while fresh, and the reads are cancelled when
 * the page is left. The starting object is the first query, so its state is
 * `reads[0]`.
 */
export function useLineageWalk(root: NodeRef, catalogIds: ReadonlyMap<string, string>) {
  const [expanded, setExpanded] = useState<NodeRef[]>([]);
  const refs = useMemo(() => [root, ...expanded], [root, expanded]);
  // `combine` is memoised by react-query, so `view` keeps its identity until an answer changes.
  const combine = useCallback(
    (results: UseQueryResult<Awaited<ReturnType<typeof controlPlaneGovernanceObjectLineage>>, ErrorBody>[]) => {
      const loaded = new Map<string, ObjectLineage>();
      const reads = refs.map((r, i): { ref: NodeRef; read: NodeRead; refetch: () => void } => {
        const q = results[i];
        const d = q.data;
        if (d?.status === 200) loaded.set(nodeKey(r), d.data);
        const read: NodeRead = q.isError ? { state: "error", error: q.error } : d?.status === 200 ? { state: "done" } : { state: "loading" };
        return { ref: r, read, refetch: () => void q.refetch() };
      });
      return { loaded, reads };
    },
    [refs],
  );
  const { loaded, reads } = useQueries({
    queries: refs.map((r) =>
      getControlPlaneGovernanceObjectLineageQueryOptions(
        catalogIds.get(r.catalog) ?? "",
        { schema: r.schema, table: r.name },
        // Fresh for a while, so the Lineage tab and this page share one answer.
        { query: { retry: false, staleTime: 30_000, enabled: catalogIds.has(r.catalog) } },
      ),
    ),
    combine,
  });

  const expand = useCallback(
    (ref: NodeRef) => {
      const key = nodeKey(ref);
      if (nodeKey(root) === key || !catalogIds.has(ref.catalog)) return;
      // The cap counts every object read or being read, so a burst of clicks
      // cannot start more than MAX_LOADED requests while the answers are pending.
      setExpanded((cur) => (cur.length + 1 >= MAX_LOADED || cur.some((r) => nodeKey(r) === key) ? cur : [...cur, ref]));
    },
    [root, catalogIds],
  );

  return { loaded, reads, expand, used: refs.length };
}
