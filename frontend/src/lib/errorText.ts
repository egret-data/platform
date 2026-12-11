import { errorStatus } from "@/lib/httpStatus";

/** What a toast says about a failed request, in plain words (FE-COPY-2).
 *  `String(e)` printed a bare "Error: " or "ApiError: " in front of the
 *  server's sentence, and printed nothing useful for a 403 or a 500. */
export function errorText(e: unknown, fallback = "Something went wrong. Try again."): string {
  const status = errorStatus(e);
  if (status === 403) return "You don’t have permission to do that. Ask a workspace admin for access.";
  if (status !== undefined && status >= 500) return "The server had a problem. Try again in a moment.";
  if (e instanceof Error && e.message.trim()) return e.message;
  if (typeof e === "string" && e.trim()) return e;
  return fallback;
}
