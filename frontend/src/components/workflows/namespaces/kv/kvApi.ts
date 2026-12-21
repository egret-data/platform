import { ApiError } from "@/api/client";
import { upstreamErrorText } from "@/lib/errorText";
import { getWorkflowGetKvValueUrl, workflowGetKvValue, workflowPutKvValue } from "@/api/generated/workflow/workflow";
import { customInstance, rawText } from "@/api/mutator";
import { isKvType, type KvType } from "./kvValue";
import { JsonNumber, parseLossless, type LosslessJson } from "./losslessJson";
import { headerText } from "./kvValue";

/** One key's latest value, its numbers as the server wrote them. */
export interface KvValueDetail {
  type: KvType;
  value: LosslessJson;
  revision: number;
  updated: string;
  description: string | null;
  expiresAt: string | null;
}

/**
 * `GET …/kv/{key}` read losslessly: the generated `workflowGetKvValue`, asked
 * for the raw body (`rawText`, the mutator's option), which `parseLossless`
 * reads. `JSON.parse` would round a number past 2^53, and W9c sends a
 * NUMBER with every digit.
 *
 * A key named `inheritance` cannot be read at the path the generated fetcher
 * builds: `…/kv/inheritance` is the inheritance listing (W9c spec §9). The
 * server matches the route on the path as sent and decodes the key
 * afterwards, so that one key is read at `…/kv/inheritanc%65`: the generated
 * URL with its last letter encoded, through the same mutator (FE-DATA-2's
 * generated client; no `fetch` of its own).
 */
export async function readKvValue(ws: string, namespace: string, key: string): Promise<KvValueDetail> {
  const res =
    key === "inheritance"
      ? await customInstance<{ data: unknown }>(
          getWorkflowGetKvValueUrl(ws, namespace, key).replace(/\/kv\/inheritance$/, "/kv/inheritanc%65"),
          { method: "GET", rawText: true },
        )
      : await workflowGetKvValue(ws, namespace, key, undefined, { rawText: true });
  const body = parseLossless(rawText(res));
  if (body === null || typeof body !== "object" || Array.isArray(body) || body instanceof JsonNumber) {
    throw new Error("the server's answer was not a KV value");
  }
  const type = String(body.type);
  if (!isKvType(type)) throw new Error(`the server answered an unknown type, ${type}`);
  const text = (v: LosslessJson | undefined) => (typeof v === "string" ? v : null);
  return {
    type,
    value: body.value ?? null,
    revision: Number(String(body.revision)),
    updated: text(body.updated) ?? "",
    description: text(body.description),
    expiresAt: text(body.expiresAt),
  };
}

/** The `code` of the 409 a create-only PUT answers when the key exists (live). */
export const KV_EXISTS = "kv_exists";

/**
 * `PUT …/kv/{key}`: `body` as `text/plain`, and the `description` and `ttl`
 * headers, each left out when there is none. `onlyIfAbsent` adds
 * `If-None-Match: *`: the server then refuses to overwrite a live key (409
 * `kv_exists`) instead of replacing it. The generated fetcher, called
 * directly (FE-DATA-2 exception): the headers differ per request, and the
 * generated mutation fixes its request options when the hook is created.
 */
export async function putKvValue(
  ws: string,
  namespace: string,
  key: string,
  body: string,
  meta: { description: string; ttl: string | null; onlyIfAbsent?: boolean },
): Promise<void> {
  const headers: Record<string, string> = {};
  if (meta.description) headers.description = headerText(meta.description);
  if (meta.ttl) headers.ttl = meta.ttl;
  if (meta.onlyIfAbsent) headers["If-None-Match"] = "*";
  await workflowPutKvValue(ws, namespace, key, body, { headers });
}

/** A create-only PUT refused because the key was created meanwhile. */
export function isKvExists(e: unknown): boolean {
  return e instanceof ApiError && e.status === 409 && e.code === KV_EXISTS;
}

/**
 * A KV request's failure as one sentence that says what happened and what to
 * do (FE-COPY-2), with the server's own words when it sent any.
 * `what` names the attempt: "The key could not be saved".
 */
export function kvErrorMessage(e: unknown, what: string): string {
  const server = e instanceof Error && e.message ? e.message.replace(/\.$/, "") : "";
  if (e instanceof ApiError) {
    if (e.status >= 500) {
      const sentence = upstreamErrorText(e, e.status);
      const base = sentence.endsWith(".") ? sentence.slice(0, -1) : sentence;
      return e.status === 503
        ? `${what}: ${base}. The store is unavailable; try again in a moment.`
        : `${what}: ${sentence}`;
    }
    switch (e.status) {
      case 403:
        return `${what}: ${server || "permission denied"}. Changing KV keys needs the workflow:manage permission; ask a workspace admin for it.`;
      case 400:
        return `${what}: ${server}. Correct it and try again.`;
      case 404:
        return `${what}: ${server}. It may have been deleted or have expired; refresh the list.`;
      case 409:
        return `${what}: ${server}. Another change to this key is in progress; try again in a moment.`;
      case 413:
        return `${what}: ${server}. Make it smaller and try again.`;
      default:
        return `${what}: ${server || `the server answered ${e.status}`}. Try again.`;
    }
  }
  if (e instanceof TypeError) return `${what}: the server could not be reached. Check your connection and try again.`;
  return `${what}: ${server || "something went wrong"}. Try again.`;
}
