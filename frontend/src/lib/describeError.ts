import { errorCode, errorStatus } from "@/lib/httpStatus";
import { isNetworkError, NETWORK_ERROR_TEXT } from "@/lib/errorText";

/**
 * What an error panel says (KI-400): a sentence for the reader, and the server's own text kept
 * apart as `details` for a "Details" disclosure. The raw response (a JSON string, a driver
 * message, a stack line) is never the sentence: a 5xx or anything that does not read as a
 * sentence goes to `details` only; a 4xx the server worded for the user stays the summary.
 */
export interface ErrorDescription {
  /** A short sentence for the reader; empty when the panel's own heading already says enough. */
  summary: string;
  /** The server's message, status and code, for a disclosure. Absent when there is nothing beyond the summary. */
  details?: string;
}

/** A message that is not for a reader: JSON, multi-line, or too long to be one sentence. */
export function looksRaw(message: string): boolean {
  const m = message.trim();
  return m.startsWith("{") || m.startsWith("[") || m.includes("\n") || m.length > 160;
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
  if (serverFault || !rawMessage || looksRaw(rawMessage)) {
    return { summary: serverFault ? "The server had a problem." : "", details };
  }
  // A 4xx sentence the server worded for the user: show it, keep the code in the disclosure.
  return { summary: rawMessage, details: facts.length ? facts.join(" · ") : undefined };
}
