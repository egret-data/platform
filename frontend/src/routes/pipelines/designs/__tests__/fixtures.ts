import type { DbtDesignDetailDto, DbtDesignListItemDto, DbtDesignViewer } from "@/api/designs.contract";

export const NO_VIEWER: DbtDesignViewer = {
  can_edit: false, can_submit: false, can_withdraw: false, can_decide: false, can_reopen: false, can_delete: false,
  can_comment: true, why_not_edit: "Only the author, an owner or a project manager can edit.", why_not_decide: "You wrote this design, so you can't approve it.",
};

export const item = (over: Partial<DbtDesignListItemDto> = {}): DbtDesignListItemDto => ({
  project_id: "p1", project_name: "Core", name: "orders-daily", title: "Orders daily", state: "draft",
  owners: [{ id: "u1", display_name: "Ana" }], author: { id: "u1", display_name: "Ana" }, deadline: "2026-12-31", pipelines: [],
  change_request_count: 0, latest_change_request: null, current_revision: 1, approved_revision: null, needs_my_decision: false,
  updated_at: "2026-12-12T10:00:00Z", created_at: "2026-12-11T10:00:00Z", ...over,
});

export const detail = (over: Partial<DbtDesignDetailDto> = {}, viewer: Partial<DbtDesignViewer> = {}): DbtDesignDetailDto => ({
  ...item(), body_md: "## Goal\n\nDaily orders.", content_sha: "abc", revision: 3, path: "docs/designs/orders-daily.md",
  submitted_revision: null, submitted_by: null, approved_by: null, approved_at: null, rejected_reason: null, rejected_by: null, rejected_at: null,
  change_requests: [], viewer: { ...NO_VIEWER, ...viewer }, ...over,
});

export const page = (items: DbtDesignListItemDto[], counts: Partial<Record<string, number>> = {}) => ({
  items, next_cursor: null,
  counts: { draft: 0, in_review: 0, approved: 0, rejected: 0, needs_my_decision: 0, ...counts },
});
