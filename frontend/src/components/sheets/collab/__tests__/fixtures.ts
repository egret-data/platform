import type { EditState, LiveEvent } from "../types";

export function editState(over: Partial<EditState> = {}): EditState {
  return {
    status: "free",
    holder: null,
    remaining_ms: null,
    idle_ms: null,
    handover: null,
    requests: [],
    can: { edit: true, take_over: false, comment: false },
    rev: 10,
    version: 3,
    layout_rev: 2,
    doc_rev: 4,
    refresh_point_at: null,
    refresh_min_ms: 1000,
    ...over,
  };
}

export function revEvent(over: Partial<{ rev: number; version: number; layout_rev: number; doc_rev: number; refresh_min_ms: number }> = {}): LiveEvent {
  return { event: "rev", data: { rev: 11, version: 3, layout_rev: 2, doc_rev: 4, refresh_min_ms: 1000, ...over } };
}
