/**
 * P4.3 routes of the in-memory dbt API: merge gate, reviews, files, diff, manifest diff, merge,
 * policy and the per-environment deploy access list. Shapes follow `openapi.json` (sha256 4c97ca19…),
 * except `environments/{env}/access`, which is not in that file yet (contract §7); its shape is the
 * one the UI expects and moves into the generated client when the backend lands.
 *
 * The gate is computed from the fake's own state (CI state, reviews, owners), so a test can approve,
 * push a commit or flip a permission and see the gate change like the real one would.
 */
import type { FakeDbtServer, Reply } from "./fakeDbtServer";

const err = (status: number, code: string, error: string, extra: Record<string, unknown> = {}): Reply => ({ status, body: { error, code, ...extra } });
type Rec = Record<string, any>;

export interface ReviewGateState {
  /** Review rows per change request number, newest first. */
  reviews: Map<number, Rec[]>;
  files: Map<number, Rec[]>;
  patches: Map<string, string>;
  manifestDiff: Map<number, Rec>;
  /** User ids that belong to the owner group `finance-data`. */
  ownerGroup: Set<string>;
  approvalsNeeded: number;
  allowOverride: boolean;
  /** The gate classifies the change as `unknown` (no manifest to compare). */
  classUnknown?: boolean;
  /** A maintainer overrode the class the gate computed. */
  overriddenTo?: string;
  rawOwner: boolean;
  /** Merge methods the policy allows. */
  methods: string[];
  policy: Rec | null;
  policyError: Reply | null;
  access: Map<string, Rec[]>;
  /** Set to make `GET gate` answer with this reply (loading and error states). */
  gateReply: Reply | null;
  gateDelayMs: number;
  nextReview: number;
  /** A head the host has and the page has not: the next files or diff read takes it in and is refused. */
  hostAhead: Map<number, string>;
  /** Asked user ids per change request number. */
  asked: Map<number, string[]>;
  /** Who may be asked. */
  people: Rec[];
  /** Set to make `PUT reviewers` answer with this reply. */
  askReply: Reply | null;
}

const U = { minh: { id: "u2", display_name: "Minh Pham" }, mai: { id: "u3", display_name: "Mai Le" }, linh: { id: "u1", display_name: "Linh Tran" } };

export function newReviewGateState(): ReviewGateState {
  return {
    reviews: new Map(),
    files: new Map(),
    patches: new Map(),
    manifestDiff: new Map(),
    ownerGroup: new Set(["u3"]),
    approvalsNeeded: 1,
    allowOverride: false,
    rawOwner: false,
    methods: ["squash", "merge"],
    policy: null,
    policyError: null,
    access: new Map(),
    gateReply: null,
    gateDelayMs: 0,
    nextReview: 1,
    hostAhead: new Map(),
    asked: new Map(),
    people: [U.mai, U.minh, U.linh].map((u) => ({ ...u, hint: null })),
    askReply: null,
  };
}

function state(s: FakeDbtServer): ReviewGateState {
  return (s as unknown as { rg: ReviewGateState }).rg;
}

const userRef = (s: FakeDbtServer) => (s.userId === "u1" ? U.linh : { id: s.userId, display_name: s.userId });

/** The gate of one change request at its current head. */
export function computeGate(s: FakeDbtServer, c: Rec): Rec {
  const st = state(s);
  const n = c.number as number;
  const reviews = st.reviews.get(n) ?? [];
  const live = reviews.filter((r) => r.state === "active" && r.head_sha === c.head_sha);
  const approvals = live.filter((r) => r.verdict === "approve" && r.counts_toward_gate);
  const changes = live.filter((r) => r.verdict === "request_changes");
  const ownerApprovals = approvals.filter((r) => st.ownerGroup.has(r.reviewer.user?.id));
  const ci = c.ci.state as string;
  const isAuthor = c.author.user?.id === s.userId;
  const req = (id: string, title: string, status: string, summary: string, fix: Rec | null = null, waiting_on: Rec[] = [], evidence: Rec = {}) => ({
    id, title, status, summary, fix, waiting_on, evidence: { from: [], ...evidence },
  });
  const reqs: Rec[] = [];
  reqs.push(req("open", "Open", c.status === "open" ? "met" : "unmet", c.status === "open" ? "The pull request is open." : `The pull request is ${c.status}.`));
  reqs.push(req("not_draft", "Ready for review", c.draft ? "unmet" : "met", c.draft ? "This is still a draft." : "Not a draft.", c.draft ? { text: "Mark it ready for review on the Git host.", action: { kind: "undraft", label: "Mark ready", target: null } } : null));
  reqs.push(req("mergeable", "No conflicts", c.host.mergeable === false ? "blocked" : "met", c.host.mergeable === false ? `The branch conflicts with ${c.base_branch}.` : `No conflicts with ${c.base_branch}.`, c.host.mergeable === false ? { text: "Resolve the conflicts on the Git host.", action: { kind: "open_conflicts", label: "Open on GitHub", target: null } } : null));
  const checkStatus = ci === "passed" ? "met" : ci === "queued" || ci === "running" ? "pending" : "unmet";
  const checkSummary = ci === "passed" ? "All checks passed on this commit." : ci === "queued" || ci === "running" ? "Checks are running on this commit." : ci === "none" ? "CI has not run on this commit." : ci === "stale" ? "CI ran on an older commit." : "A check failed on this commit.";
  reqs.push(req("checks:slim-build", "CI: slim-build", checkStatus, checkSummary, checkStatus === "unmet" ? (ci === "failed" ? { text: "Open the failed check, fix the model, push.", action: { kind: "open_check", label: "Open check", target: "slim-build" } } : { text: "Run the checks again.", action: { kind: "rerun_ci", label: "Re-run checks", target: null } }) : null, [], { check: { name: "slim-build", status: ci === "passed" ? "passed" : ci === "failed" ? "failed" : ci, run_id: c.ci.run_id } }));
  const needA = st.approvalsNeeded;
  reqs.push(req("approvals", "Approvals", approvals.length >= needA ? "met" : "unmet", `${approvals.length} of ${needA} approval${needA === 1 ? "" : "s"}.`, approvals.length >= needA ? null : { text: `Ask a reviewer for ${needA - approvals.length} more approval.`, action: { kind: isAuthor ? "request_review" : "approve", label: isAuthor ? "Request a review" : "Approve", target: null } }, approvals.length >= needA ? [] : [{ role: "editor" }], { have: approvals.length, need: needA, from: approvals.map((r) => r.reviewer.user).filter(Boolean) }));
  reqs.push(req("no_changes_requested", "No requested changes", changes.length ? "unmet" : "met", changes.length ? `${changes[0].reviewer.user?.display_name ?? changes[0].reviewer.host_login} asked for changes.` : "Nobody asked for changes.", changes.length ? { text: "Fix what was asked, then ask them to review again.", action: { kind: "request_review", label: "Request a review", target: null } } : null, changes.map((r) => ({ user: r.reviewer.user })).filter((w) => w.user), { from: changes.map((r) => r.reviewer.user).filter(Boolean) }));
  if (c.touches_finance !== false && (n === 13 || n === 12)) {
    reqs.push(req("owners:finance-data", "Owner approval: finance-data", ownerApprovals.length ? "met" : "unmet", ownerApprovals.length ? "finance-data approved." : st.rawOwner ? "models/marts/finance/ needs one approval from user:3f2b8c1e-5a44-4d0e-9b61-0c7d2e8f9a10." : "models/marts/finance/ needs one approval from finance-data.", ownerApprovals.length ? null : { text: "Ask finance-data to approve.", action: { kind: "request_review", label: "Request a review", target: null } }, ownerApprovals.length ? [] : (st.rawOwner ? [{ group: "user:3f2b8c1e-5a44-4d0e-9b61-0c7d2e8f9a10" }] : [{ group: "finance-data" }, { user: U.mai }]), { have: ownerApprovals.length, need: 1, from: ownerApprovals.map((r) => r.reviewer.user) }));
  }
  reqs.push(req("author_not_reviewer", "Reviewer is not the author", "met", "The author is not counted as a reviewer."));
  reqs.push(req("policy_valid", "Policy is valid", st.policy?.errors?.length ? "blocked" : "met", st.policy?.errors?.length ? "egret.yml has errors; the last valid policy is used." : "egret.yml is valid.", st.policy?.errors?.length ? { text: "Fix egret.yml on the base branch.", action: { kind: "open_policy", label: "Open policy", target: null } } : null));
  const rank: Record<string, number> = { unmet: 0, blocked: 0, pending: 1, met: 2, skipped: 3 };
  reqs.sort((a, b) => rank[a.status] - rank[b.status]);
  const firstOpen = reqs.find((r) => r.status === "unmet" || r.status === "blocked") ?? reqs.find((r) => r.status === "pending");
  const canMerge = reqs.every((r) => r.status === "met" || r.status === "skipped");
  const floorOverride = st.allowOverride && s.platformPermissions.includes("dbt:gate:override") && !isAuthor;
  const mayMerge = s.permissions.includes("dbt:merge");
  return {
    head_sha: c.head_sha,
    evaluated_at: "2026-12-09T08:00:00Z",
    can_merge: canMerge,
    classification: { class: st.classUnknown ? "unknown" : n === 13 ? "model_extending" : "minor", reasons: st.classUnknown ? ["no_manifest_on_head"] : n === 13 ? ["public_model_added:revenue_by_region"] : [], computed_for_head: c.head_sha, ...(st.overriddenTo ? { overridden_to: st.overriddenTo } : {}) },
    policy: { source: st.policy?.source ?? "egret_yml", source_sha: st.policy?.source_sha ?? "5c1d9e0a7b3f4e2d8a6c0b1f9e7d3a5c2b4f6e80", floor_applied: false, errors: (st.policy?.errors ?? []).map((e: Rec) => e.message) },
    next_step: firstOpen ? { requirement_id: firstOpen.id, text: firstOpen.fix?.text ?? firstOpen.summary } : null,
    requirements: reqs,
    methods: { allowed: st.methods, default: st.methods[0] },
    viewer: {
      can_review: s.permissions.includes("dbt:review") && !isAuthor,
      can_merge: mayMerge && canMerge,
      can_override: floorOverride,
      why_not_merge: !mayMerge ? "You need the dbt:merge permission to merge." : !canMerge ? "The merge rules are not met yet." : null,
    },
  };
}

function crOf(s: FakeDbtServer, n: number): Rec | undefined {
  return (s as unknown as { changeRequests: Rec[] }).changeRequests.find((x) => x.number === n);
}

/** Asked people first, then anyone else who reviewed this change. */
function reviewersOf(s: FakeDbtServer, c: Rec): Rec {
  const st = state(s);
  const n = c.number as number;
  const reviews = st.reviews.get(n) ?? [];
  const asked = st.asked.get(n) ?? [];
  const current = (match: (r: Rec) => boolean) => {
    const v = reviews.filter((r) => match(r) && r.state === "active" && r.head_sha === c.head_sha).map((r) => r.verdict);
    return v.includes("approve") ? "approved" : v.includes("request_changes") ? "changes_requested" : v.length ? "commented" : "waiting";
  };
  const ids = [...new Set([...asked, ...reviews.filter((r) => r.state !== "dismissed" && r.reviewer.user).map((r) => r.reviewer.user.id as string)])].filter((id) => id !== c.author.user?.id);
  const person = (id: string) => st.people.find((p) => p.id === id) ?? { ...(reviews.find((r) => r.reviewer.user?.id === id)?.reviewer.user ?? { id, display_name: id }), hint: null };
  const logins = [...new Set(reviews.filter((r) => r.state !== "dismissed" && !r.reviewer.user).map((r) => r.reviewer.host_login as string))].filter((l) => l !== c.author.host_login);
  return {
    can_edit: c.status === "open" && s.permissions.includes("dbt:cr:create"),
    items: [
      ...ids.map((id) => ({ person: person(id), login: null, state: current((r) => r.reviewer.user?.id === id), by_rule: null, asked: asked.includes(id) })),
      ...logins.map((login) => ({ person: null, login, state: current((r) => !r.reviewer.user && r.reviewer.host_login === login), by_rule: null, asked: false })),
    ],
  };
}

/** Adds change requests 13 (needs review) and 14 (draft with a conflict), files, diffs and a policy. */
export function seedReviewGate(s: FakeDbtServer) {
  const st = state(s);
  const crs = (s as unknown as { changeRequests: Rec[] }).changeRequests;
  const base = crs[0];
  const mk = (n: number, o: Rec) => ({ ...base, id: `cr${n}`, number: n, host: { ...base.host, url: `https://github.com/acme/shop/pull/${n}` }, ...o });
  const sha13 = "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432";
  crs.unshift(
    mk(13, { title: "Add revenue_by_region mart", status: "open", draft: false, head_branch: "feature/revenue-region", head_sha: sha13, author: { user: U.minh, host_login: "minhpham" }, ci: { state: "passed", run_id: "run13a", head_sha: sha13, finished_at: "2026-12-09T07:40:00Z" }, schema: { name: "ci_cr13", state: "active" }, description: "Revenue by region for the finance dashboard." }),
    mk(14, { title: "Fix currency cast in fct_revenue", status: "open", draft: true, head_branch: "fix/currency-cast", head_sha: "1a2b3c4d5e6f708192a3b4c5d6e7f80910111213", author: { user: U.minh, host_login: "minhpham" }, ci: { state: "running", run_id: "run14a", head_sha: "1a2b3c4d5e6f708192a3b4c5d6e7f80910111213", finished_at: null }, schema: { name: "ci_cr14", state: "active" }, host: { ...base.host, url: "https://github.com/acme/shop/pull/14", mergeable: false } }),
  );
  const f = (path: string, status: string, add: number, del: number, kind: string, extra: Rec = {}) => ({ path, status, previous_path: null, additions: add, deletions: del, kind, model: null, owners_hit: [], too_large: false, ...extra });
  const files13 = [
    f("models/marts/finance/revenue_by_region.sql", "added", 42, 0, "model", { model: "model.shop.revenue_by_region", owners_hit: ["finance-data"] }),
    f("models/marts/finance/revenue_by_region.yml", "added", 28, 0, "yaml", { owners_hit: ["finance-data"] }),
    f("models/staging/stg_orders.sql", "modified", 3, 1, "model", { model: "model.shop.stg_orders" }),
    f("macros/to_vnd.sql", "modified", 6, 2, "macro"),
    f("seeds/region_map.csv", "added", 5000, 0, "seed", { too_large: true }),
    f("profiles.yml", "modified", 2, 2, "other"),
  ];
  st.files.set(13, files13);
  st.files.set(12, files13.slice(0, 3).map((x) => ({ ...x, owners_hit: x.owners_hit })));
  st.files.set(11, [f("models/staging/stg_orders.sql", "modified", 3, 1, "model", { model: "model.shop.stg_orders" })]);
  st.files.set(14, []);
  st.patches.set("models/marts/finance/revenue_by_region.sql", "@@ -0,0 +1,12 @@\n+{{ config(materialized='table') }}\n+\n+select\n+    r.region_name,\n+    date_trunc('day', o.ordered_at) as order_day,\n+    sum(o.amount_vnd) as revenue_vnd\n+from {{ ref('stg_orders') }} o\n+join {{ ref('region_map') }} r on r.region_id = o.region_id\n+group by 1, 2\n");
  st.patches.set("models/staging/stg_orders.sql", "@@ -8,7 +8,9 @@ select\n     id as order_id,\n     customer_id,\n-    amount as amount_vnd,\n+    amount as amount_vnd,\n+    region_id,\n+    ordered_at,\n     status\n from {{ source('shop', 'orders') }}\n");
  st.patches.set("macros/to_vnd.sql", "@@ -1,5 +1,9 @@\n {% macro to_vnd(col) %}\n-    cast({{ col }} as decimal(18, 0))\n+    cast(round({{ col }}, 0) as decimal(18, 0))\n {% endmacro %}\n");
  const md = (unique_id: string, name: string, change: string, o: Rec = {}) => ({ unique_id, name, change, columns_added: [], columns_removed: [], columns_changed: [], materialization: null, grain: null, unique_key: null, access: null, contract_changed: false, checksum_changed: false, ...o });
  st.manifestDiff.set(13, { head_sha: sha13, baseline: { release_id: "rel1", release_label: "r1" }, models: [md("model.shop.revenue_by_region", "revenue_by_region", "added", { columns_added: ["region_name", "order_day", "revenue_vnd"], materialization: { before: null, after: "table" }, access: { before: null, after: "public" } }), md("model.shop.stg_orders", "stg_orders", "modified", { columns_added: ["region_id", "ordered_at"], checksum_changed: true })], sources_added: [], sources_removed: [] });
  st.manifestDiff.set(12, { head_sha: base.head_sha, baseline: { release_id: "rel1", release_label: "r1" }, models: [md("model.shop.orders_daily", "orders_daily", "added", { columns_added: ["order_day", "orders", "revenue"], materialization: { before: null, after: "table" } })], sources_added: [], sources_removed: [] });
  st.reviews.set(13, []);
  st.policy = {
    source: "egret_yml",
    source_sha: "5c1d9e0a7b3f4e2d8a6c0b1f9e7d3a5c2b4f6e80",
    loaded_at: "2026-12-09T06:00:00Z",
    effective: {
      version: 1,
      review: { required_approvals: 1, dismiss_stale: true, allow_self_approval: false, model_extending: { required_approvals: 2, require: ["project_owner"] } },
      merge: { methods: ["squash", "merge"], require_mergeable: true },
      checks: { required: ["parse", "lint", "impact", "slim-build", "tests"] },
      owners: [{ paths: ["models/marts/finance/**"], owners: ["group:finance-data"], approvals: 1 }, { paths: ["macros/**"], owners: ["role:admin"], approvals: 1 }],
      project_owners: ["group:data-platform"],
      protected_paths: ["egret.yml", ".github/**"],
      design_gate: { enabled: false, path: "docs/design", status: "accepted", require: "changed" },
    },
    floor: { min_approvals: 1, forbid_self_approval: true, required_checks: ["parse", "slim-build"], allow_override: false, require_design_gate: null },
    errors: [],
    overridden_by_floor: [],
  };
  st.access.set("env-prod", [
    { principal_kind: "group", principal_id: "data-platform", principal_name: "data-platform", can_request: true, can_approve: true, can_rollback: true },
    { principal_kind: "user", principal_id: "u3", principal_name: "Mai Le", can_request: true, can_approve: false, can_rollback: false },
  ]);
  st.access.set("env-stg", []);
}

/** Routes under `/change-requests/{n}/...`, `/policy` and `/environments/{env}/access`. `null` when `rel` is none of them. */
export function handleReviewGate(s: FakeDbtServer, method: string, rel: string, query: URLSearchParams, b: Rec): Reply | null {
  const st = state(s);
  const need = (perm: string): Reply | null => (s.permissions.includes(perm) ? null : err(403, "forbidden", `You need the ${perm} permission.`));

  if (rel === "/policy" && method === "GET") {
    const d = need("dbt:cr:read");
    if (d) return d;
    if (st.policyError) return st.policyError;
    return { status: 200, body: st.policy ?? { source: "default", source_sha: null, loaded_at: null, effective: { version: 1, review: { required_approvals: 1, dismiss_stale: true, allow_self_approval: false, model_extending: { required_approvals: 1, require: [] } }, merge: { methods: ["squash"], require_mergeable: true }, checks: { required: ["parse"] }, owners: [], project_owners: [], protected_paths: [], design_gate: { enabled: false, path: "", status: "", require: "changed" } }, floor: { min_approvals: 1, forbid_self_approval: true, required_checks: [], allow_override: false }, errors: [], overridden_by_floor: [] } };
  }
  const am = /^\/environments\/([^/]+)\/access$/.exec(rel);
  if (am && method === "GET") {
    const d = need("dbt:release:read");
    if (d) return d;
    return { status: 200, body: { environment_id: am[1], restricted: (st.access.get(am[1]) ?? []).length > 0, items: st.access.get(am[1]) ?? [] } };
  }
  if (am && method === "PUT") {
    const d = need("dbt:policy:manage");
    if (d) return d;
    st.access.set(am[1], b.items ?? []);
    return { status: 200, body: { environment_id: am[1], restricted: (b.items ?? []).length > 0, items: b.items ?? [] } };
  }

  if (rel.startsWith("/change-requests/")) {
    const d = need("dbt:cr:read");
    if (d && /\/(gate|reviews|files|diff|manifest-diff|merge)/.test(rel)) return d;
  }
  const rv = /^\/change-requests\/(\d+)\/reviewers(\/candidates)?$/.exec(rel);
  if (rv) {
    const c = crOf(s, Number(rv[1]));
    if (!c) return err(404, "change_request_not_found", "pull request not found");
    if (method === "GET" && !rv[2]) return need("dbt:cr:read") ?? { status: 200, body: reviewersOf(s, c) };
    const d = need("dbt:cr:create");
    if (d) return d;
    if (method === "GET") {
      const q = (query.get("q") ?? "").toLowerCase();
      return { status: 200, body: { people: st.people.filter((p) => p.id !== c.author.user?.id && p.display_name.toLowerCase().includes(q)) } };
    }
    if (method === "PUT") {
      if (st.askReply) return st.askReply;
      if (c.status !== "open") return err(409, "change_request_not_open", "this pull request is not open");
      st.asked.set(c.number, b.user_ids);
      return { status: 200, body: reviewersOf(s, c) };
    }
  }

  const m = /^\/change-requests\/(\d+)\/(gate|reviews|files|diff|manifest-diff|merge)(?:\/([^/]+)\/dismiss)?$/.exec(rel);
  if (!m) return null;
  const n = Number(m[1]);
  const c = crOf(s, n);
  if (!c) return err(404, "change_request_not_found", "pull request not found");
  const what = m[2];
  const ahead = st.hostAhead.get(n);
  if (ahead && (what === "files" || what === "diff")) {
    st.hostAhead.delete(n);
    c.head_sha = ahead;
    return err(409, "review_head_changed", "the pull request has a newer commit than the one you reviewed");
  }

  if (what === "gate" && method === "GET") {
    if (st.gateReply) return st.gateReply;
    return { status: 200, body: computeGate(s, c) };
  }
  if (what === "files" && method === "GET") return { status: 200, body: { head_sha: c.head_sha, files: st.files.get(n) ?? [], truncated: false } };
  if (what === "diff" && method === "GET") {
    const path = query.get("path") ?? "";
    const file = (st.files.get(n) ?? []).find((x) => x.path === path);
    if (!file) return err(404, "file_not_in_diff", "That file is not part of this pull request.");
    const lang = path.endsWith(".sql") ? "sql" : path.endsWith(".yml") ? "yaml" : "text";
    if (/(^|\/)profiles\.yml$/.test(path)) return { status: 200, body: { path, language: "redacted", patch: null, truncated: false, too_large: false, host_url: null, base_sha: "ffee0011", head_sha: c.head_sha } };
    if (file.too_large) return { status: 200, body: { path, language: lang, patch: null, truncated: false, too_large: true, host_url: `${c.host.url}/files`, base_sha: "ffee0011", head_sha: c.head_sha } };
    return { status: 200, body: { path, language: lang, patch: st.patches.get(path) ?? "@@ -1 +1 @@\n-old\n+new\n", truncated: false, too_large: false, host_url: null, base_sha: "ffee0011", head_sha: c.head_sha } };
  }
  if (what === "manifest-diff" && method === "GET") {
    const md = st.manifestDiff.get(n);
    return md ? { status: 200, body: md } : err(404, "plan_not_ready", "The plan is not ready: CI has not parsed this commit yet.");
  }
  if (what === "reviews" && method === "GET") return { status: 200, body: { items: st.reviews.get(n) ?? [] } };
  if (what === "reviews" && method === "POST") {
    const d = need("dbt:review");
    if (d) return d;
    if (c.status !== "open") return err(409, "change_request_not_open", "This pull request is merged or closed.");
    if (b.head_sha !== c.head_sha) return err(409, "review_head_changed", "The branch has new commits.");
    if (b.verdict !== "comment" && c.author.user?.id === s.userId) return err(403, "self_review", "You wrote this change.");
    if (b.verdict === "request_changes" && !String(b.body ?? "").trim()) return err(400, "validation", "Say what should change.");
    const list = st.reviews.get(n) ?? [];
    for (const r of list) if (r.reviewer.user?.id === s.userId && r.state === "active" && r.verdict !== "comment") {
      r.state = "dismissed";
      r.dismiss_reason = "superseded";
    }
    const row = { id: `rv${st.nextReview++}`, verdict: b.verdict, state: "active", reviewer: { user: userRef(s), host_login: null }, source: "egret", head_sha: c.head_sha, body: b.body ?? null, submitted_at: "2026-12-09T08:05:00Z", dismissed_by: null, dismiss_reason: null, counts_toward_gate: b.verdict !== "comment", not_counted_reason: null };
    st.reviews.set(n, [row, ...list]);
    const { id, verdict, state: rowState, reviewer, head_sha, body, dismiss_reason, submitted_at } = row;
    s.addCrEvent(n, { id: `e-${id}`, kind: "review_submitted", actor: reviewer.user, at: submitted_at, review: { id, verdict, state: rowState, reviewer, head_sha, body, dismiss_reason, submitted_at } });
    return { status: 200, body: row };
  }
  if (what === "merge" && method === "POST") {
    const d = need("dbt:merge");
    if (d) return d;
    if (c.status !== "open") return err(409, "change_request_not_open", "This pull request is merged or closed.");
    if (b.head_sha !== c.head_sha) return err(409, "merge_head_changed", "The head changed.");
    const method2 = b.method ?? st.methods[0];
    if (!st.methods.includes(method2)) return err(422, "merge_method_not_allowed", "That merge method is not allowed.");
    const gate = computeGate(s, c);
    let overridden = false;
    if (!gate.can_merge) {
      if (!b.override) return err(409, "gate_not_satisfied", "The merge gate is not satisfied.", { gate });
      if (String(b.override.reason ?? "").trim().length < 10) return err(400, "override_reason_required", "Give a reason of at least 10 characters.");
      if (c.author.user?.id === s.userId) return err(403, "self_override", "You cannot override your own pull request.");
      if (!st.allowOverride || !s.platformPermissions.includes("dbt:gate:override")) return err(403, "override_disabled", "Override is off.");
      overridden = true;
    }
    Object.assign(c, { status: "merged", merged_at: "2026-12-09T08:10:00Z", merged_sha: "77aa88bb99cc00dd11ee22ff33445566778899aa" });
    return { status: 200, body: { merged_sha: c.merged_sha, method: method2, overridden } };
  }
  return null;
}
