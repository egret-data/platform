/** Addresses below `/pipelines/:workspace/jobs/`. */
const base = (ws: string) => `/pipelines/${encodeURIComponent(ws)}`;

export const pipelinesPath = (ws: string) => base(ws);

export const jobChangePath = (ws: string, projectId: string, requestId: string) =>
  `${base(ws)}/jobs/changes/${encodeURIComponent(projectId)}/${encodeURIComponent(requestId)}`;

export const pullRequestPath = (ws: string, projectId: string, number: number) =>
  `${base(ws)}/changes/${encodeURIComponent(projectId)}/${number}`;
