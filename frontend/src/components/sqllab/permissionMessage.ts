import { errorCode, errorStatus } from "@/lib/httpStatus";

/**
 * The one sentence SQL Lab shows when the server refuses a call for a missing
 * `query:run` permission — a Viewer without it (KI-385). It names the missing
 * permission and the role that grants it, matching
 * `docs/platform/explore/sql-lab/permissions.md`.
 */
export const SQL_LAB_PERMISSION_MESSAGE =
  "SQL Lab needs the query:run permission, which your workspace role does not have. Ask a workspace admin for the Editor role.";

/** True for a 403 caused by missing `query:run` (not a feature-disabled refusal). */
export function isQueryRunForbidden(err: unknown): boolean {
  return errorStatus(err) === 403 && errorCode(err) !== "feature_disabled";
}
