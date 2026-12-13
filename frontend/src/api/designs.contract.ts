/**
 * TEMPORARY — hand-written from the PR 22 API contract (`pr22-designs-api-contract.md`, D1–D13).
 *
 * The server has no Designs API yet, so `npm run gen:api` cannot produce these. Every name below is the
 * name the generated client will use (`Dbt…Dto`), so the swap is: run `gen:api`, delete this file and
 * `designs.ts`'s `apiJson` calls, and point the imports at `@/api/generated/...`. Do not extend this file;
 * change the contract and regenerate instead (FE-DATA-2).
 */

export type DbtDesignState = "draft" | "in_review" | "approved" | "rejected";

import type { DbtUserRef } from "@/api/generated/model/dbtUserRef";

export type DbtDesignCrRef = { number: number; title: string; status: string; gate_met: boolean | null };

export type DbtDesignRefDto = {
  name: string;
  title: string;
  state: DbtDesignState;
  project_id: string;
  approved_revision: number | null;
  approved_by: DbtUserRef | null;
  approved_at: string | null;
};

export type DbtDesignListItemDto = {
  project_id: string;
  project_name: string;
  name: string;
  title: string;
  state: DbtDesignState;
  owners: DbtUserRef[];
  author: DbtUserRef | null;
  deadline: string | null;
  pipelines: string[];
  change_request_count: number;
  latest_change_request: DbtDesignCrRef | null;
  current_revision: number;
  approved_revision: number | null;
  needs_my_decision: boolean;
  updated_at: string;
  created_at: string;
};

export type DbtDesignViewer = {
  can_edit: boolean;
  can_submit: boolean;
  can_withdraw: boolean;
  can_decide: boolean;
  can_reopen: boolean;
  can_delete: boolean;
  can_comment: boolean;
  why_not_edit: string | null;
  why_not_decide: string | null;
};

export type DbtDesignDetailDto = DbtDesignListItemDto & {
  body_md: string;
  content_sha: string;
  revision: number;
  path: string;
  submitted_revision: number | null;
  submitted_by: DbtUserRef | null;
  approved_by: DbtUserRef | null;
  approved_at: string | null;
  rejected_reason: string | null;
  rejected_by: DbtUserRef | null;
  rejected_at: string | null;
  change_requests: DbtDesignCrRef[];
  viewer: DbtDesignViewer;
};

export type DbtDesignCounts = { draft: number; in_review: number; approved: number; rejected: number; needs_my_decision: number };

export type DbtDesignPage = { items: DbtDesignListItemDto[]; next_cursor: string | null; counts: DbtDesignCounts };

export type DbtDesignCommentDto = {
  id: string;
  kind: "comment" | "event";
  author: DbtUserRef | null;
  event: string | null;
  body_md: string | null;
  data: Record<string, unknown> | null;
  created_at: string;
};
export type DbtDesignCommentPage = { items: DbtDesignCommentDto[]; next_cursor: string | null };

export type DbtDesignHistoryItem = {
  at: string;
  actor: DbtUserRef | null;
  event: string;
  revision: number | null;
  content_sha: string | null;
  data: Record<string, unknown> | null;
};
export type DbtDesignHistoryPage = { items: DbtDesignHistoryItem[]; next_cursor: string | null };

export type DbtDesignExportDto = { path: string; content_md: string; content_sha: string; state: DbtDesignState };

export type DbtCreateDesignRequest = {
  name: string;
  title: string;
  template: "pipeline" | "blank";
  owners?: string[];
  deadline?: string | null;
  pipelines?: string[];
  body_md?: string;
};
export type DbtUpdateDesignRequest = {
  base_revision: number;
  title?: string;
  body_md?: string;
  owners?: string[];
  deadline?: string | null;
  pipelines?: string[];
};
export type DbtDesignActionRequest = Record<string, never>;
export type DbtApproveDesignRequest = { comment?: string };
export type DbtRejectDesignRequest = { reason: string };
export type DbtCreateDesignCommentRequest = { body_md: string };

export type DbtDesignListParams = {
  project?: string;
  state?: string;
  owner?: string;
  mine?: boolean;
  needs_my_decision?: boolean;
  q?: string;
  limit?: number;
  cursor?: string;
};

/**
 * Gate fix actions the Designs API adds (contract D-gate): `link_design` opens the picker on the change request,
 * `open_design` goes to the linked design. The generated `DbtGateActionKind` has neither yet, so GateBar compares
 * the kind as a string. `DbtDesignGatePolicy.require` also gains `approved` next to `changed` and `exists`.
 */
export type DbtGateDesignActionKind = "link_design" | "open_design";
export type DbtDesignGateRequire = "changed" | "exists" | "approved";
