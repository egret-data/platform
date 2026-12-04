import { ApiError } from "@/api/client";

/**
 * The refusals the dbt API sends with a `code` (spec §6.1). The Studio reacts
 * to each differently, so the call sites ask for the kind, never for a status.
 */
export type DbtErrorKind =
  | "session_not_ready"
  | "file_changed"
  | "protected_branch"
  | "personal_schema_unsupported"
  | "feature_disabled"
  | "not_implemented"
  | "forbidden"
  | "not_found"
  | "other";

export function dbtErrorKind(error: unknown): DbtErrorKind {
  if (!(error instanceof ApiError)) return "other";
  switch (error.code) {
    case "session_not_ready":
    case "file_changed":
    case "protected_branch":
    case "personal_schema_unsupported":
    case "feature_disabled":
    case "not_implemented":
      return error.code;
  }
  if (error.status === 403) return "forbidden";
  if (error.status === 404) return "not_found";
  // A 501 with no code is still "not built yet".
  if (error.status === 501) return "not_implemented";
  return "other";
}

/** What to tell the user, in words that say what to do (FE-COPY-2). */
export function dbtErrorMessage(error: unknown, fallback: string): string {
  switch (dbtErrorKind(error)) {
    case "session_not_ready":
      return "The session is still starting. Wait for it to be ready, then try again.";
    case "file_changed":
      return "This file changed on the server after you opened it. Reload it, or overwrite it with your version.";
    case "protected_branch":
      return "This branch is protected, so you cannot commit to it. Create a new branch and commit there.";
    case "personal_schema_unsupported":
      return "This engine cannot give you a personal schema. Choose a Trino engine that Ranger controls.";
    case "not_implemented":
      return "This part of dbt Studio is not available on this server yet.";
    case "feature_disabled":
      return "dbt Studio is switched off for this workspace.";
    default:
      return (error instanceof Error && error.message) || fallback;
  }
}
