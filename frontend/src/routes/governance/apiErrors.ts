import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";

/*
 * The Classification area's coded refusals (plan 2026-10-21 "Global
 * Constraints", error codes): the body is `{error, code, …fields}`, where
 * `error` keeps a full sentence and `code` is stable. Each narrower returns
 * the typed body when `e` is an `ApiError` carrying that code and an object
 * body, else `null`. The narrowers check the code, not the fields: the server
 * owns the shape, and these types follow it.
 */

/** A rule or policy named in a refusal; a hand-written (engine) policy has no rule id. */
export type NamedRule = { id: string | null; name: string };

/** `table_tag_mask_conflict` (400): a table-level classification would meet a mask on the same table. */
export type TableTagMaskConflict = {
  error: string;
  code: "table_tag_mask_conflict";
  tag: string;
  tagId: string;
  warehouseId: string | null;
  schema: string;
  table: string;
  mask: string;
  maskOrigin: "rule" | "policy";
  moreTables: boolean;
  /** The other table-level attachments, up to a server limit (absent from an older server). */
  otherTables?: { warehouseId: string; schema: string; table: string }[];
  otherTablesTruncated?: boolean;
};

/** `rule_overlap` (409): two masks or row filters would decide one coordinate. */
export type RuleOverlapBody = {
  error: string;
  code: "rule_overlap";
  rules: NamedRule[];
  coordinate: string;
  kind: string;
};

/** `tag_in_use` (409): rules still use the classification's key. */
export type TagInUse = { error: string; code: "tag_in_use"; rules: { id: string; name: string }[] };

/** `tag_name_taken` (409): another classification has this name. */
export type TagNameTaken = {
  error: string;
  code: "tag_name_taken";
  name: string;
  existing: { id: string; key: string; name: string };
};

/** `tag_key_taken` (409): another classification has this key. */
export type TagKeyTaken = { error: string; code: "tag_key_taken"; key: string; existing: { id: string; name: string } };

/** `tag_key_invalid` (400): the key has a character outside `allowed` (`a-z 0-9 : -`). */
export type TagKeyInvalid = { error: string; code: "tag_key_invalid"; key: string; allowed: string };

function bodyOf<T>(e: unknown, code: string): T | null {
  if (!(e instanceof ApiError) || e.code !== code) return null;
  const body = e.body;
  if (typeof body !== "object" || body === null) return null;
  return body as T;
}

export const tableTagMaskConflict = (e: unknown) => bodyOf<TableTagMaskConflict>(e, "table_tag_mask_conflict");

/** "Other tables carry it too: a.b, c.d, and more." — or `null` when no other table is on the tag. */
export function otherTablesText(conflict: TableTagMaskConflict): string | null {
  if (!conflict.moreTables) return null;
  const listed = (conflict.otherTables ?? []).map((t) => `${t.schema}.${t.table}`);
  if (listed.length === 0) return "Other tables carry it too.";
  const more = conflict.otherTablesTruncated ? ", and more" : "";
  return `Other tables carry it too: ${listed.join(", ")}${more}.`;
}
export const ruleOverlap = (e: unknown) => bodyOf<RuleOverlapBody>(e, "rule_overlap");
export const tagInUse = (e: unknown) => bodyOf<TagInUse>(e, "tag_in_use");
export const tagNameTaken = (e: unknown) => bodyOf<TagNameTaken>(e, "tag_name_taken");
export const tagKeyTaken = (e: unknown) => bodyOf<TagKeyTaken>(e, "tag_key_taken");
export const tagKeyInvalid = (e: unknown) => bodyOf<TagKeyInvalid>(e, "tag_key_invalid");

/**
 * `ci_schema_rule_forbidden` (422): a mask or row filter aimed at a CI schema (`ci_*`, wildcards
 * included). CI schemas are fenced by a deny for everyone, so a rule there would suggest a
 * protection their copy tables do not carry. The server's sentence is technical; this is the one
 * people see.
 */
export const CI_SCHEMA_RULE_FORBIDDEN_MESSAGE =
  "CI schemas are temporary and blocked for everyone; put masks and row filters on the published table instead.";

export function isCiSchemaRuleForbidden(e: unknown): boolean {
  return e instanceof ApiError && e.status === 422 && e.code === "ci_schema_rule_forbidden";
}

/** 422 `wap_schema_rule_forbidden`: a mask or row filter aimed at a release schema `<schema>__r<n>` of a safe-publish environment. */
export const WAP_SCHEMA_RULE_FORBIDDEN_MESSAGE =
  "Release schemas (named like marts__r12) hold temporary copies that only the build account and platform admins can read; put masks and row filters on the published table instead.";

export function isWapSchemaRuleForbidden(e: unknown): boolean {
  return e instanceof ApiError && e.status === 422 && e.code === "wap_schema_rule_forbidden";
}

/** The sentence to show for a failed save: ours for the refusals we know, otherwise the server's. */
export function ruleSaveMessage(e: unknown, fallback: string): string {
  if (isCiSchemaRuleForbidden(e)) return CI_SCHEMA_RULE_FORBIDDEN_MESSAGE;
  if (isWapSchemaRuleForbidden(e)) return WAP_SCHEMA_RULE_FORBIDDEN_MESSAGE;
  return errorText(e, fallback);
}
