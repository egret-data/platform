/**
 * The addresses of the pipeline screens. A DAG or task name goes in the query only: it may be `.`, hold a slash
 * or a percent sign, and a path segment would be normalised or split by the router and every proxy on the way.
 */
const enc = encodeURIComponent;

const withQuery = (path: string, query: Record<string, string | number | null | undefined>) => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value !== null && value !== undefined) params.set(key, String(value));
  }
  const q = params.toString();
  return q ? `${path}?${q}` : path;
};

const base = (ws: string) => `/pipelines/${enc(ws)}/airflow`;

export type PipelineTab = "runs" | "overview" | "tasks" | "code";

export const listPath = (ws: string, q: { env?: string | null; project?: string | null; tab?: string | null }) =>
  withQuery(`/pipelines/${enc(ws)}`, { env: q.env, project: q.project, tab: q.tab });

export const pipelinePath = (
  ws: string,
  envId: string,
  dag: string,
  q: { tab?: PipelineTab; view?: string; runs?: number; run?: string } = {},
) => withQuery(`${base(ws)}/${enc(envId)}/pipeline`, { dag, tab: q.tab, view: q.view, runs: q.runs, run: q.run });

export const runPath = (ws: string, runId: string) => `${base(ws)}/runs/${enc(runId)}`;

export const taskPath = (
  ws: string,
  runId: string,
  task: string,
  q: { index?: number; try?: number; tab?: "log" | "sql" | "details" | "code" } = {},
) => withQuery(`${runPath(ws, runId)}/task`, { task, index: q.index, try: q.try, tab: q.tab });

export const releasePath = (ws: string, projectId: string, releaseId: string) =>
  `/pipelines/${enc(ws)}/deploy/${enc(projectId)}/releases/${enc(releaseId)}`;
