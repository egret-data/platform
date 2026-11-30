import type {
  WorkflowAggregateFlowMetricParams,
  WorkflowAggregateTaskMetricParams,
  WorkflowListExecutionMetricsParams,
  WorkflowListFlowsParams,
  WorkflowListTriggersParams,
} from "@/api/generated/model";

/**
 * Every workflow query key, prefixed `["workflows", …]` (FE-DATA-2, spec §8).
 *
 * The orval hooks are called with these keys (`query: { queryKey }`), so a
 * mutation invalidates through this factory and never through a URL-shaped
 * key it would have to rebuild. `all` reaches every one of them.
 *
 * **The workspace is part of every key that a workspace scopes.** The flow
 * list and the schema are per workspace (the schema is filtered by the
 * workspace's features), and the query cache outlives a workspace switch: a
 * key without the slug would hand workspace B the list it cached for A for
 * the whole of `queryClient`'s `staleTime`. The keys taking an id do not need
 * it — a flow, version or execution id is a UUID, unique across workspaces.
 *
 * The slug sits behind a literal `"ws"` so that no workspace slug can spell
 * the prefix of an id-keyed key: a workspace called `flow` would otherwise
 * share `["workflows", "flow"]` with every flow.
 */
export const workflowsKeys = {
  all: ["workflows"] as const,
  flows: (ws: string, params?: WorkflowListFlowsParams) =>
    params ? (["workflows", "ws", ws, "flows", params] as const) : (["workflows", "ws", ws, "flows"] as const),
  flow: (id: string) => ["workflows", "flow", id] as const,
  versions: (id: string) => ["workflows", "flow", id, "versions"] as const,
  /**
   * A flow's triggers and their state (`GET …/flows/{id}/triggers`, W7e spec §3.5), under
   * `flow(id)`: a save of the flow, which may add or drop triggers, refreshes them.
   */
  flowTriggers: (id: string) => ["workflows", "flow", id, "triggers"] as const,
  /**
   * The workspace's triggers (`GET …/workflows/triggers`, W7e spec §3.5); without `params` it
   * reaches every page and filter, which a switch invalidates.
   */
  triggers: (ws: string, params?: WorkflowListTriggersParams) =>
    params ? (["workflows", "ws", ws, "triggers", params] as const) : (["workflows", "ws", ws, "triggers"] as const),
  version: (id: string, v: number) => ["workflows", "flow", id, "versions", v] as const,
  schema: (ws: string) => ["workflows", "ws", ws, "schema"] as const,
  execution: (id: string) => ["workflows", "execution", id] as const,
  /**
   * The waiting Pause's `onResume` inputs, read by the Resume dialog (`POST …/resume/validate`,
   * package 7c). Deliberately NOT under `execution(id)`: refreshing the execution after a resume
   * or a refusal must not POST validate again.
   */
  resumeInputs: (id: string) => ["workflows", "resume-inputs", id] as const,
  /**
   * The direct children of an execution (`GET …/executions?parent=`), under
   * `execution(id)` so refreshing the execution refreshes them too.
   */
  executionChildren: (id: string) => ["workflows", "execution", id, "children"] as const,
  /**
   * The execution's graph with its states (`GET …/executions/{id}/graph`,
   * W7c spec §4), per set of expanded `Subflow`s, under `execution(id)`.
   */
  executionGraph: (id: string, subflows: readonly string[]) => ["workflows", "execution", id, "graph", subflows] as const,
  /**
   * One file of an execution (`path` is its `kestra:///` URI), under
   * `execution(id)`: every read of it (`metas`, a `preview` per row cap) is
   * keyed beneath this one.
   */
  executionFile: (id: string, path: string) => ["workflows", "execution", id, "file", path] as const,
  executionFileMetas: (id: string, path: string) => ["workflows", "execution", id, "file", path, "metas"] as const,
  executionFilePreview: (id: string, path: string, maxRows: number) =>
    ["workflows", "execution", id, "file", path, "preview", maxRows] as const,
  /**
   * A page of the executions list. `params` is what the list was asked for
   * (`ExecutionsList`'s filters, the pinned flow, the expanded namespaces), not
   * the request: a time preset is turned into `since` at fetch time, so the key
   * stays the same between polls. Without `params` it reaches every page.
   */
  /**
   * The namespaces list (`GET …/namespaces`, W7d spec §3.1), and with
   * `prefix` one subtree of it (the Overview's child namespaces). Without
   * `prefix` the key is a prefix of every subtree's, so invalidating it
   * reaches them all.
   */
  namespaces: (ws: string, prefix?: string) =>
    prefix === undefined
      ? (["workflows", "ws", ws, "namespaces"] as const)
      : (["workflows", "ws", ws, "namespaces", { prefix }] as const),
  /**
   * One namespace (`GET …/namespaces/{ns}`). Under `ws`: a namespace is a name,
   * not a UUID, and repeats across workspaces. Placed beside the list rather
   * than under it, so a subtree's key never collides with a namespace called
   * like a filter.
   */
  namespace: (ws: string, namespace: string) => ["workflows", "ws", ws, "namespace", namespace] as const,
  /**
   * A namespace's live KV keys (`GET …/namespaces/{ns}/kv`), under
   * `namespace(ws, ns)`: invalidating the namespace (its counts) refreshes
   * them, and invalidating this reaches every value and the inherited list
   * below it.
   */
  kv: (ws: string, namespace: string) => ["workflows", "ws", ws, "namespace", namespace, "kv"] as const,
  /** One key's latest value (`GET …/kv/{key}`). */
  kvValue: (ws: string, namespace: string, key: string) =>
    ["workflows", "ws", ws, "namespace", namespace, "kv", "value", key] as const,
  /** The keys inherited from the namespace's parents (`GET …/kv/inheritance`). */
  kvInherited: (ws: string, namespace: string) => ["workflows", "ws", ws, "namespace", namespace, "kv", "inherited"] as const,
  /**
   * A namespace's files (W9b's routes), under `namespace(ws, ns)`. Every
   * listing below is reached by invalidating this one after a write. An open
   * file's content is NOT a query (`useNamespaceFile` holds it as the
   * editor's base), so no invalidation replaces text being edited.
   */
  nsFiles: (ws: string, namespace: string) => ["workflows", "ws", ws, "namespace", namespace, "files"] as const,
  /** The live children of one directory (`GET …/files/directory?path`), `/` for the root. */
  nsDirectory: (ws: string, namespace: string, dir: string) =>
    ["workflows", "ws", ws, "namespace", namespace, "files", "directory", dir] as const,
  /** The live files whose path contains `q` (`GET …/files/search`). */
  nsFileSearch: (ws: string, namespace: string, q: string) =>
    ["workflows", "ws", ws, "namespace", namespace, "files", "search", q] as const,
  /** One file's revisions (`GET …/files/revisions?path`). */
  nsFileRevisions: (ws: string, namespace: string, path: string) =>
    ["workflows", "ws", ws, "namespace", namespace, "files", "revisions", path] as const,
  /** One revision's bytes (`GET …/files?path&revision`): immutable, so cached as is. */
  nsFileRevision: (ws: string, namespace: string, path: string, revision: number) =>
    ["workflows", "ws", ws, "namespace", namespace, "files", "revisions", path, revision] as const,
  /**
   * A namespace's dependencies graph (`GET …/namespaces/{ns}/dependencies`, W7d spec §3.4), under
   * `namespace(ws, ns)`: built from every flow's saved draft on each request, nothing stored.
   */
  nsDependencies: (ws: string, namespace: string) => ["workflows", "ws", ws, "namespace", namespace, "dependencies"] as const,
  /** The distinct namespaces executions exist in (`GET …/executions/namespaces`), the list's namespace picker. */
  executionNamespaces: (ws: string) => ["workflows", "ws", ws, "execution-namespaces"] as const,
  /** The distinct flow keys of one namespace's executions, the list's flow picker. */
  executionFlows: (ws: string, namespace: string) => ["workflows", "ws", ws, "execution-namespaces", namespace, "flows"] as const,
  /** An execution's metrics (`GET …/executions/{id}/metrics`), under `execution(id)`: a refresh of the execution refreshes them. */
  executionMetrics: (id: string, params: WorkflowListExecutionMetricsParams) =>
    ["workflows", "execution", id, "metrics", params] as const,
  /**
   * A flow's metrics (the Metrics tab), under `ws`: a flow is addressed by namespace and key,
   * which repeat across workspaces. `flowMetricNames` is the flow-level metric picker.
   */
  flowMetricNames: (ws: string, namespace: string, flow: string) =>
    ["workflows", "ws", ws, "metrics", namespace, flow, "names"] as const,
  /** The metric names one task emitted. */
  taskMetricNames: (ws: string, namespace: string, flow: string, taskId: string) =>
    ["workflows", "ws", ws, "metrics", namespace, flow, "names", taskId] as const,
  /** The tasks of a flow that emitted metrics. */
  tasksWithMetrics: (ws: string, namespace: string, flow: string) =>
    ["workflows", "ws", ws, "metrics", namespace, flow, "tasks"] as const,
  /** One metric aggregated across a flow's executions; `params` is the window and aggregation. */
  flowMetricAggregate: (
    ws: string,
    namespace: string,
    flow: string,
    metric: string,
    params: WorkflowAggregateFlowMetricParams,
  ) => ["workflows", "ws", ws, "metrics", namespace, flow, "agg", metric, params] as const,
  /** One task's metric aggregated across a flow's executions. */
  taskMetricAggregate: (
    ws: string,
    namespace: string,
    flow: string,
    taskId: string,
    metric: string,
    params: WorkflowAggregateTaskMetricParams,
  ) => ["workflows", "ws", ws, "metrics", namespace, flow, "agg", taskId, metric, params] as const,
  executions: (ws: string, params?: object) =>
    params
      ? (["workflows", "ws", ws, "executions", params] as const)
      : (["workflows", "ws", ws, "executions"] as const),
};
