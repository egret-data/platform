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
  /(?:^|\n)\s*at\s+(?:async\s+)?[\w$.<>[\]/-]+\s*\([^)\n]*:\d+(?::\d+)?\)|traceback \(most recent call last\)|\bFile "[^"]+", line \d+/im;

const SQL_IDENT = String.raw`[\w."\x60\[\]]+`;
const SQL_TEXT = new RegExp(
  [
    String.raw`^select\s+(?:distinct\s+)?(?:\*|\d+(?:\.\d+)?|'(?:[^']|'')*'|null\b|true\b|false\b|${SQL_IDENT}\s*\([^)]*\)|.+?\s+from\s+${SQL_IDENT}(?:\s+(?:where|group|order|limit|offset|join|left|right|inner|outer|cross|full|union|having|as|on|using)\b|\s*;?\s*$))`,
    String.raw`^insert\s+into\s+${SQL_IDENT}(?:\s*\(|\s+(?:values|select)\b|\s*;?\s*$)`,
    String.raw`^update\s+${SQL_IDENT}\s+set\s+${SQL_IDENT}\s*=`,
    String.raw`^delete\s+from\s+${SQL_IDENT}(?:\s+(?:where|using|returning)\b|\s*;?\s*$)`,
    String.raw`^create\s+(?:or\s+replace\s+)?(?:table|view|index|schema|database|warehouse|materialized\s+view)\s+(?:if\s+not\s+exists\s+)?${SQL_IDENT}(?:\s*\(|\s+(?:as|on)\b|\s*;?\s*$)`,
    String.raw`^alter\s+table\s+${SQL_IDENT}\s+\w+`,
    String.raw`^drop\s+(?:table|view|index|schema|database|materialized\s+view)\s+(?:if\s+exists\s+)?${SQL_IDENT}`,
    String.raw`^with\s+\w+\s+as\s*\(`,
    String.raw`^truncate\s+table\s+${SQL_IDENT}`,
    String.raw`^(?:grant|revoke)\s+.+?\s+on\s+\S+\s+(?:to|from)\s+\S+`,
  ].join("|"),
  "i",
);

const PATH_TOKEN =
  /(?:^|[\s"'(:=])(\/(?:[\w.@+%-]+\/)+[\w.@+%-]+|[a-zA-Z]:[\\/][^\s"')]+)/g;
const API_ROUTE_PREFIX = /^\/(?:api|perm|data-api|ranger|oauth|api-docs)\//;
const PATH_TRAVERSAL = /(?:^|[\s/"'(=:])\.\.(?:[/\\]|$)|%2e/i;

/** Any absolute path is raw, except an API route and a quoted namespace-file logical name. */
function hasRawPath(message: string): boolean {
  PATH_TOKEN.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = PATH_TOKEN.exec(message)) !== null) {
    const path = match[1];
    if (API_ROUTE_PREFIX.test(path)) continue;
    const start = match.index + match[0].length - path.length;
    const end = start + path.length;
    const before = message[start - 1];
    const after = message[end];
    const quoted = (before === "'" && after === "'") || (before === '"' && after === '"');
    if (quoted && /\bnamespace file\s+$/i.test(message.slice(0, start - 1))) continue;
    return true;
  }
  return false;
}

const POSTGRES_ERROR =
  /\bSQLSTATE\b|\bduplicate key value violates unique constraint\b|\bviolates (?:foreign key|check|not-null) constraint\b/i;
const POSTGRES_SEVERITY = /^\s*(?:ERROR|FATAL|PANIC):\s/;

/** SQL_TEXT is anchored at the start of a statement, so also test after a `:` or `;` label in a longer message. */
function hasSqlStatement(message: string): boolean {
  if (SQL_TEXT.test(message)) return true;
  const boundary = /[:;]\s*/g;
  let match: RegExpExecArray | null;
  while ((match = boundary.exec(message)) !== null) {
    if (SQL_TEXT.test(message.slice(match.index + match[0].length))) return true;
  }
  return false;
}

/** A message that is not for a reader: JSON, HTML, a stack trace, SQL, a file path, a Postgres driver error, multi-line or too long. */
export function looksRaw(message: string, options: { allowLong?: boolean } = {}): boolean {
  const m = message.trim();
  if (!m) return false;
  if (m.startsWith("{") || m.startsWith("[") || m.startsWith("<")) return true;
  if (m.includes("\n") || (!options.allowLong && m.length > 160)) return true;
  if (STACK_TRACE.test(m)) return true;
  if (hasSqlStatement(m)) return true;
  if (PATH_TRAVERSAL.test(m)) return true;
  if (hasRawPath(m)) return true;
  if (POSTGRES_ERROR.test(m) || POSTGRES_SEVERITY.test(m)) return true;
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

const UPSTREAM_STATUSES = new Set([502, 503, 504]);

function messageOf(e: unknown): string {
  const msg = e && typeof e === "object" && "message" in e ? (e as { message?: unknown }).message : undefined;
  return typeof msg === "string" ? msg.trim() : typeof e === "string" ? e.trim() : "";
}

function withRequestId(text: string, e: unknown): string {
  const id = requestIdOf(e);
  return id ? `${text} (Request id: ${id})` : text;
}

/** The one sentence a 500 shows; the request id is appended when the API sent one. */
export function serverErrorText(e: unknown): string {
  return withRequestId(SERVER_ERROR_TEXT, e);
}

/** The short sentence a 502/503/504 upstream error carried, when it reads as one. */
export function upstreamSentence(e: unknown, status: number): string | undefined {
  if (!UPSTREAM_STATUSES.has(status)) return undefined;
  const message = messageOf(e);
  return message && !looksRaw(message) ? message : undefined;
}

/** What a 5xx shows: a readable upstream sentence on 502/503/504, the shared sentence for 500, plus the request id. */
export function upstreamErrorText(e: unknown, status: number): string {
  const sentence = upstreamSentence(e, status);
  return sentence ? withRequestId(sentence, e) : serverErrorText(e);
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
  // A bare "forbidden" (or nothing) is replaced by the plain sentence; a specific reason from the
  // server ("requires ws_admin") is the more useful thing to show, so it stays.
  if (status === 403) {
    const reason = messageOf(e);
    if (reason && reason.toLowerCase() !== "forbidden" && !looksRaw(reason)) return reason;
    return "You don’t have permission to do that. Ask a workspace admin for access.";
  }
  // A 5xx is egret's fault: never a raw response body; an upstream 502/503/504 may keep its short sentence.
  if (status !== undefined && status >= 500) return upstreamErrorText(e, status);
  const fromMsg = friendlyMessage(messageOf(e), status);
  if (fromMsg) return fromMsg;
  return fallback;
}
