import { errorCode, errorStatus } from "@/lib/httpStatus";
import {
  isNetworkError,
  looksLikeStatusText,
  looksRaw,
  NETWORK_ERROR_TEXT,
  serverErrorText,
  upstreamErrorText,
} from "@/lib/errorText";

export { looksRaw };

/**
 * What an error panel says (KI-400, KI-434): a sentence for the reader, and the server's own
 * text kept apart as `details` for a "Details" disclosure. The raw response (a JSON string,
 * an HTML page, a driver message, a stack line, SQL) is never the sentence: a 5xx or anything
 * that does not read as a sentence goes to `details` only; a 4xx the server worded for the
 * user stays the summary.
 */
export interface ErrorDescription {
  /** A short sentence for the reader; empty when the panel's own heading already says enough. */
  summary: string;
  /** The server's message, status and code, for a disclosure. Absent when there is nothing beyond the summary. */
  details?: string;
}

export function describeError(err: unknown): ErrorDescription {
  if (isNetworkError(err)) return { summary: NETWORK_ERROR_TEXT };
  const status = errorStatus(err);
  const code = errorCode(err);
  const rawMessage =
    err && typeof err === "object" && "message" in err && typeof (err as { message?: unknown }).message === "string"
      ? (err as { message: string }).message.trim()
      : "";
  const facts = [status !== undefined ? `HTTP ${status}` : null, code ? `code: ${code}` : null].filter(Boolean);
  const details = [...facts, rawMessage].filter(Boolean).join(" · ") || undefined;
  const serverFault = status !== undefined && status >= 500;
  if (status === undefined && rawMessage) {
    return { summary: "Something went wrong.", details };
  }
  if (serverFault) {
    const upstream = upstreamErrorText(err, status);
    if (upstream !== serverErrorText(err)) {
      return { summary: upstream, details: facts.length ? facts.join(" · ") : undefined };
    }
    return { summary: upstream, details };
  }
  if (!rawMessage || looksRaw(rawMessage) || looksLikeStatusText(rawMessage)) {
    return { summary: "", details };
  }
  // A 4xx sentence the server worded for the user: show it, keep the code in the disclosure.
  return { summary: rawMessage, details: facts.length ? facts.join(" · ") : undefined };
}
