import { errorStatus } from "@/lib/httpStatus";

/** What a toast says about a failed request, in plain words (FE-COPY-2).
 *  `String(e)` printed a bare "Error: " or "ApiError: " in front of the
 *  server's sentence, and printed nothing useful for a 403 or a 500. */
export const NETWORK_ERROR_TEXT = "Could not reach the server. Check your connection and try again.";

/** What a 5xx says (FE-COPY-2, KI-400/KI-434): never the raw response body, one sentence
 *  that says what happened and what to do. The request id is added when the API sent one. */
export const SERVER_ERROR_TEXT =
  "Something went wrong on the server. Try again; if it keeps failing, contact your admin.";

const BARE_STATUS_TEXT =
  /^(bad request|unauthorized|payment required|forbidden|not found|method not allowed|not acceptable|conflict|gone|precondition failed|payload too large|unsupported media type|unprocessable entity|too many requests|internal server error|not implemented|bad gateway|service unavailable|gateway timeout)\.?$/i;

const STACK_TRACE =
  /(^|\n)\s*at\s+[\w$.<>[\]/-]+\s*\(?|traceback \(most recent call last\)|\bFile "[^"]+", line \d+/i;

const SQL_TEXT =
  /^\s*(select\s+[\s\S]+?\s+from\s|insert\s+into\s|update\s+\S+\s+set\s|delete\s+from\s|create\s+(or\s+replace\s+)?(table|view|index|schema|database|warehouse|materialized)\b|alter\s+table\b|drop\s+(table|view|index|schema|database|materialized)\b|with\s+\w+\s+as\s*\(|truncate\s+table\b|grant\s+\S+\s+on\s|revoke\s+\S+\s+on\s)/i;

/** A message that is not for a reader: JSON, HTML, a stack trace, SQL, multi-line or too long. */
export function looksRaw(message: string): boolean {
  const m = message.trim();
  if (!m) return false;
  if (m.startsWith("{") || m.startsWith("[") || m.startsWith("<")) return true;
  if (m.includes("\n") || m.length > 160) return true;
  if (STACK_TRACE.test(m)) return true;
  if (SQL_TEXT.test(m)) return true;
  return false;
}

/** A bare HTTP reason phrase ("Bad Request") is not a sentence the server wrote for the reader. */
export function looksLikeStatusText(message: string): boolean {
  return BARE_STATUS_TEXT.test(message.trim());
}

function requestIdOf(e: unknown): string | undefined {
  if (!e || typeof e !== "object") return undefined;
  const rec = e as Record<string, unknown>;
  if (typeof rec.requestId === "string" && rec.requestId.trim()) return rec.requestId.trim();
  const body = rec.body;
  if (!body || typeof body !== "object") return undefined;
  const b = body as Record<string, unknown>;
  for (const v of [b.request_id, b.requestId]) {
    if (typeof v === "string" && v.trim()) return v.trim();
  }
  const nested = b.error;
  if (nested && typeof nested === "object") {
    const n = nested as Record<string, unknown>;
    for (const v of [n.request_id, n.requestId]) {
      if (typeof v === "string" && v.trim()) return v.trim();
    }
  }
  return undefined;
}

/** The one sentence a 5xx shows; the request id is appended when the API sent one. */
export function serverErrorText(e: unknown): string {
  const id = requestIdOf(e);
  return id ? `${SERVER_ERROR_TEXT} (Request id: ${id})` : SERVER_ERROR_TEXT;
}

/** What `fetch` throws when the request never got an answer. The wording differs per browser. */
export function isNetworkError(e: unknown): boolean {
  return e instanceof TypeError && /failed to fetch|networkerror|load failed|network request failed/i.test(e.message);
}

function friendlyMessage(text: string, status: number | undefined): string | undefined {
  const m = text.trim();
  if (!m) return undefined;
  // A bare HTTP phrase becomes the message only for a non-JSON HTTP response's statusText, never a sentence.
  if (looksRaw(m) || (status !== undefined && looksLikeStatusText(m))) return undefined;
  return m;
}

export function errorText(e: unknown, fallback = "Something went wrong. Try again."): string {
  if (isNetworkError(e)) return NETWORK_ERROR_TEXT;
  const status = errorStatus(e);
  const msg = e && typeof e === "object" && "message" in e ? (e as { message?: unknown }).message : undefined;
  // A bare "forbidden" (or nothing) is replaced by the plain sentence; a specific reason from the
  // server ("requires ws_admin") is the more useful thing to show, so it stays.
  if (status === 403) {
    const reason = typeof msg === "string" ? msg.trim() : typeof e === "string" ? e.trim() : "";
    if (reason && reason.toLowerCase() !== "forbidden" && !looksRaw(reason)) return reason;
    return "You don’t have permission to do that. Ask a workspace admin for access.";
  }
  // A 5xx is egret's fault: never its response body, a sentence with the request id when one came back.
  if (status !== undefined && status >= 500) return serverErrorText(e);
  const fromMsg = typeof msg === "string" ? friendlyMessage(msg, status) : undefined;
  if (fromMsg) return fromMsg;
  if (typeof e === "string") {
    const fromString = friendlyMessage(e, status);
    if (fromString) return fromString;
  }
  return fallback;
}
