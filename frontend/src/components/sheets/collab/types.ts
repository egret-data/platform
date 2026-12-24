/**
 * TODO(S5-B1): the wire types of the S5 collaboration contract, written by hand from spec §9.2 and §9.3 until task B1 lands
 * the generated ones (`@/api/generated/model`). Delete this file then and import the generated types instead; the names
 * and fields are the spec's, so the swap is one import line per file. Do not add anything here that §9 does not name.
 */

/** "Former user" as the name when the account is gone. */
export interface Person {
  id: string;
  name: string;
}

export interface EditRequest {
  id: string;
  user: Person;
  expires_in_ms: number;
  can_start: boolean;
}

export interface EditState {
  status: "free" | "held" | "reserved";
  holder: { user: Person; you: boolean; this_client: boolean } | null;
  /** Until takeable; 0 = takeable now. */
  remaining_ms: number | null;
  idle_ms: number | null;
  handover: { to: Person; this_client: boolean; reason: "take_over" | "request" | "own_tab"; ready: boolean; remaining_ms: number } | null;
  requests: EditRequest[];
  can: { edit: boolean; take_over: boolean; comment: boolean };
  rev: number;
  version: number;
  layout_rev: number;
  doc_rev: number;
  refresh_point_at: string | null;
  refresh_min_ms: number;
}

/** The data of the `rev` event (§9.3). */
export interface RevEvent {
  rev: number;
  version: number;
  layout_rev: number;
  doc_rev: number;
  refresh_min_ms: number;
}

/** The events of `GET …/stream` (§9.3). An unknown event is dropped before it gets here. */
export type LiveEvent =
  | { event: "hello"; data: EditState }
  | { event: "state"; data: EditState }
  | { event: "rev"; data: RevEvent }
  | { event: "refresh"; data: { refresh_point_at: string | null } }
  | { event: "comments"; data: Record<string, never> }
  | { event: "trashed"; data: Record<string, never> }
  | { event: "revoked"; data: Record<string, never> }
  | { event: "bye"; data: { retry_ms: number } };
