import { errorStatus } from "@/lib/httpStatus";

/** What a toast says about a failed request, in plain words (FE-COPY-2).
 *  `String(e)` printed a bare "Error: " or "ApiError: " in front of the
 *  server's sentence, and printed nothing useful for a 403 or a 500. */
export const NETWORK_ERROR_TEXT = "Could not reach the server. Check your connection and try again.";

/** What `fetch` throws when the request never got an answer. The wording differs per browser. */
export function isNetworkError(e: unknown): boolean {
  return e instanceof TypeError && /failed to fetch|networkerror|load failed|network request failed/i.test(e.message);
}

export function errorText(e: unknown, fallback = "Something went wrong. Try again."): string {
  if (isNetworkError(e)) return NETWORK_ERROR_TEXT;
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
