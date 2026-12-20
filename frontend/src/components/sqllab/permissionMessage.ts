import { errorCode, errorStatus } from "@/lib/httpStatus";

/**
 * The one sentence SQL Lab shows when the server refuses a call for a missing
 * `query:run` permission — a Viewer without it (KI-385). It names the missing
 * permission and the role that grants it, matching
 * `docs/platform/explore/sql-lab/permissions.md`.
 */
export const SQL_LAB_PERMISSION_MESSAGE =
  "SQL Lab needs the query:run permission, which your workspace role does not have. Ask a workspace admin for the Editor role.";

/** The server's bare `forbidden` (the PDP's missing-permission refusal), not a
 *  policy denial carrying its own code or message. */
function isBareForbidden(err: unknown): boolean {
  if (errorCode(err) === "forbidden") return true;
  const message = err instanceof Error ? err.message.trim().toLowerCase() : "";
  return message === "forbidden";
}

/**
 * True for a 403 caused by missing `query:run`. A `feature_disabled` refusal and
 * a policy denial (Ranger/Cedar, with its own code or message) keep their own
 * message. When the caller's workspace permissions say they already hold
 * `query:run` (`holdsQueryRun === true`), a 403 is a policy/object refusal, not
 * this one.
 */
export function isQueryRunForbidden(err: unknown, holdsQueryRun?: boolean): boolean {
  return (
    errorStatus(err) === 403 &&
    errorCode(err) !== "feature_disabled" &&
    holdsQueryRun !== true &&
    isBareForbidden(err)
  );
}

/**
 * The sentence to show for a refused SQL Lab call: query:run guidance for the
 * missing-permission case, the server's own message for another 403 that
 * carries one (for example a policy denial or `feature_disabled`), else the
 * caller's generic fallback.
 */
export function sqlLabRefusalMessage(err: unknown, fallback: string, holdsQueryRun?: boolean): string {
  if (isQueryRunForbidden(err, holdsQueryRun)) return SQL_LAB_PERMISSION_MESSAGE;
  const message = err instanceof Error ? err.message.trim() : "";
  if (errorStatus(err) === 403 && message && message.toLowerCase() !== "forbidden") return message;
  return fallback;
}
