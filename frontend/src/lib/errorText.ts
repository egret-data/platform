import { errorStatus } from "@/lib/httpStatus";

/** What a toast says about a failed request, in plain words (FE-COPY-2).
 *  `String(e)` printed a bare "Error: " or "ApiError: " in front of the
 *  server's sentence, and printed nothing useful for a 403 or a 500. */
export function errorText(e: unknown, fallback = "Something went wrong. Try again."): string {
  const status = errorStatus(e);
  const msg = e && typeof e === "object" && "message" in e ? (e as { message?: unknown }).message : undefined;
  // A bare "forbidden" (or nothing) is replaced by the plain sentence; a specific reason from the
  // server ("requires ws_admin") is the more useful thing to show, so it stays.
  if (status === 403) {
    const reason = typeof msg === "string" ? msg.trim() : typeof e === "string" ? e.trim() : "";
    if (reason && reason.toLowerCase() !== "forbidden") return reason;
    return "You don’t have permission to do that. Ask a workspace admin for access.";
  }
  if (typeof msg === "string" && msg.trim()) return msg;
  if (typeof e === "string" && e.trim()) return e;
  if (status !== undefined && status >= 500) return "The server had a problem. Try again in a moment.";
  return fallback;
}
