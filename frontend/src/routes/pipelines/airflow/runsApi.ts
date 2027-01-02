/**
 * Reads and writes of the pipeline screens, written by hand against the plan's API until the generated hooks
 * exist. Every request goes through the same mutator as theirs.
 */
import { replaceEqualDeep, useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { customInstance } from "@/api/mutator";
import { isFinalReadError } from "@/components/dbt/dbtErrors";
import type {
  AirflowAction, AirflowCode, AirflowGrid, AirflowPipelineDetail, AirflowPipelinePageData, AirflowPipelineTasks,
  AirflowRunDetail,
} from "./airflowRunTypes";

const BUSY_MS = 5000;
const IDLE_MS = 30000;

export function pollEvery(busy: boolean): number {
  return busy ? BUSY_MS : IDLE_MS;
}

/** The newer of two reads by `as_of`: an answer that comes late does not take the screen back. */
export function newest<T extends { as_of: string | null }>(old: T | undefined, next: T): T {
  if (old?.as_of && next.as_of && Date.parse(next.as_of) < Date.parse(old.as_of)) return old;
  return next;
}

type Dated = { as_of: string | null };

const keepNewest = (old: unknown, next: unknown) => replaceEqualDeep(old, newest(old as Dated | undefined, next as Dated));

type Pages = { pages: Dated[]; pageParams: unknown[] };

/** `keepNewest` for each page of a list, against the page that was asked with the same cursor. */
function keepNewestPages(old: unknown, next: unknown) {
  const before = old as Pages | undefined;
  const after = next as Pages;
  const pages = after.pages.map((page, i) =>
    before?.pageParams[i] === after.pageParams[i] ? newest(before?.pages[i], page) : page,
  );
  return replaceEqualDeep(old, { ...after, pages });
}

function liveOptions<T>(busy: (data: T) => boolean) {
  return {
    refetchInterval: (query: { state: { data?: unknown; error: unknown } }) => {
      if (isFinalReadError(query.state.error)) return false as const;
      return pollEvery(query.state.data !== undefined && busy(query.state.data as T));
    },
    retry: (count: number, e: Error) => !isFinalReadError(e) && count < 1,
  };
}

const url = (ws: string, path: string, query: Record<string, string | number | null | undefined> = {}) => {
  const params = new URLSearchParams();
  for (const [k, v] of Object.entries(query)) if (v !== null && v !== undefined) params.set(k, String(v));
  const q = params.toString();
  return `/api/ws/${encodeURIComponent(ws)}/airflow${path}${q ? `?${q}` : ""}`;
};

const get = async <T>(address: string, signal?: AbortSignal) =>
  (await customInstance<{ data: T }>(address, { method: "GET", signal })).data;

const write = async (address: string, method: "POST" | "PATCH", body: unknown) =>
  (await customInstance<{ data: AirflowAction }>(address, { method, body: JSON.stringify(body) })).data;

const envPipeline = (env: string) => `/environments/${encodeURIComponent(env)}/pipeline`;

export const runsKey = (ws: string) => ["airflow-runs", ws] as const;

export type ListFilter = { env_type: "production" | "staging"; project: string | null; state: "all" | "failed" | "paused" };

const running = (state: string | undefined) => state === "running" || state === "queued";

export function usePipelines(ws: string, filter: ListFilter) {
  return useInfiniteQuery({
    queryKey: [...runsKey(ws), "list", filter],
    queryFn: ({ pageParam, signal }) =>
      get<AirflowPipelinePageData>(url(ws, "/pipelines", { ...filter, cursor: pageParam }), signal),
    initialPageParam: null as string | null,
    getNextPageParam: (page) => page.next_cursor,
    structuralSharing: keepNewestPages,
    ...liveOptions<{ pages: AirflowPipelinePageData[] }>((d) =>
      d.pages.some((p) => p.items.some((i) => running(i.last_run?.state))),
    ),
  });
}

export function usePipeline(ws: string, env: string, dag: string) {
  return useQuery({
    queryKey: [...runsKey(ws), "pipeline", env, dag],
    queryFn: ({ signal }) => get<AirflowPipelineDetail>(url(ws, envPipeline(env), { dag_id: dag }), signal),
    structuralSharing: keepNewest,
    ...liveOptions<AirflowPipelineDetail>((d) => running(d.pipeline.last_run?.state)),
  });
}

export function useGrid(ws: string, env: string, dag: string, runs: number, before: string | null) {
  return useQuery({
    queryKey: [...runsKey(ws), "grid", env, dag, runs, before],
    queryFn: ({ signal }) =>
      get<AirflowGrid>(url(ws, `${envPipeline(env)}/grid`, { dag_id: dag, runs, before }), signal),
    structuralSharing: keepNewest,
    ...liveOptions<AirflowGrid>((d) => d.runs.some((r) => running(r.run.state))),
  });
}

export function useTasks(ws: string, env: string, dag: string) {
  return useQuery({
    queryKey: [...runsKey(ws), "tasks", env, dag],
    queryFn: ({ signal }) => get<AirflowPipelineTasks>(url(ws, `${envPipeline(env)}/tasks`, { dag_id: dag }), signal),
    structuralSharing: keepNewest,
    ...liveOptions<AirflowPipelineTasks>((d) => d.items.some((t) => running(t.last?.state))),
  });
}

export function useCode(ws: string, env: string, dag: string) {
  return useQuery({
    queryKey: [...runsKey(ws), "code", env, dag],
    queryFn: ({ signal }) => get<AirflowCode>(url(ws, `${envPipeline(env)}/code`, { dag_id: dag }), signal),
    retry: (count, e) => !isFinalReadError(e) && count < 1,
  });
}

export function useTaskCopies(ws: string, runId: string, taskId: string) {
  return useInfiniteQuery({
    queryKey: [...runsKey(ws), "copies", runId, taskId],
    queryFn: ({ pageParam, signal }) =>
      get<AirflowRunDetail>(url(ws, `/runs/${encodeURIComponent(runId)}`, { task_id: taskId, cursor: pageParam }), signal),
    initialPageParam: null as string | null,
    getNextPageParam: (page) => page.next_cursor,
    structuralSharing: keepNewestPages,
    ...liveOptions<{ pages: AirflowRunDetail[] }>((d) => running(d.pages[0]?.run.state)),
  });
}

export const startRun = (
  ws: string,
  env: string,
  body: { action_id: string; dag_id: string; version: string; also_if_running: boolean },
) => write(url(ws, `${envPipeline(env)}/runs`), "POST", body);

export const setSwitch = (ws: string, env: string, body: { action_id: string; dag_id: string; on: boolean }) =>
  write(url(ws, envPipeline(env)), "PATCH", body);

export const readAction = (ws: string, id: string) => get<AirflowAction>(url(ws, `/actions/${encodeURIComponent(id)}`));
