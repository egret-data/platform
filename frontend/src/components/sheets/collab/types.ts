import type { EditState, EditsEvent, PresenceEvent, ResyncEvent, StreamBye, StreamRefresh, StreamRev } from "@/api/generated/model";

export type { EditCan, EditHandover, EditHolder, EditRequest, EditState, HandoverReason, Person } from "@/api/generated/model";

/** The data of the `rev` event (§9.3). */
export type RevEvent = StreamRev;

/**
 * The events of `GET …/stream` (§9.3). They are not OpenAPI schemas (the stream is not a JSON route), so the union is
 * composed here from the generated pieces. An unknown event is dropped before it gets here.
 */
export type LiveEvent =
  | { event: "hello"; data: EditState }
  | { event: "state"; data: EditState }
  | { event: "rev"; data: RevEvent }
  | { event: "refresh"; data: StreamRefresh }
  | { event: "comments"; data: Record<string, never> }
  /** The next three come only where the workbook is edited together (`EditState.mode` is `coedit`). */
  | { event: "edits"; data: EditsEvent }
  | { event: "presence"; data: PresenceEvent }
  | { event: "resync"; data: ResyncEvent }
  | { event: "trashed"; data: Record<string, never> }
  | { event: "revoked"; data: Record<string, never> }
  | { event: "bye"; data: StreamBye };
