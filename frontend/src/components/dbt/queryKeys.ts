/**
 * Query keys for the dbt Studio area (FE-DATA-2). The generated hooks own the
 * keys of the plain reads; these are the ones the Studio builds itself.
 * Everything is prefixed `dbt`.
 */
export const dbtKeys = {
  all: (ws: string) => ["dbt", ws] as const,
  project: (ws: string, id: string) => ["dbt", ws, "project", id] as const,
  /** Everything under one project's session: files, git, invocations, lineage. */
  session: (ws: string, id: string) => ["dbt", ws, "session", id] as const,
  file: (ws: string, id: string, path: string) => ["dbt", ws, "session", id, "file", path] as const,
  diff: (ws: string, id: string, path: string) => ["dbt", ws, "session", id, "diff", path] as const,
  lineage: (ws: string, id: string, select: string) => ["dbt", ws, "session", id, "lineage", select] as const,
};
