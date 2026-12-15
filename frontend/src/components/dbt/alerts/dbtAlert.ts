import type { CreateSchedule, DbtAlertCondition, DbtAlertKind, DbtAlertScope, DbtAlertScopeKind } from "@/api/generated/model";
import { localTimezone } from "@/lib/cronSchedule";

/** What the person picks in "When", in the words of the UX draft. */
export const ALERT_KIND_LABEL: Record<DbtAlertKind, string> = {
  node_failed: "A model or test fails",
  freshness_error: "Data is late (freshness error)",
  freshness_warn: "Data is late (freshness warn)",
  pipeline_failed: "A pipeline fails",
  build_time_above: "Build time is above a limit",
  deadline_missed: "A pipeline misses its deadline",
};

export const ALERT_KINDS = Object.keys(ALERT_KIND_LABEL) as DbtAlertKind[];

export const SCOPE_KIND_LABEL: Record<DbtAlertScopeKind, string> = {
  project: "The whole project",
  node: "This model",
  tag: "A tag",
  pipeline: "A pipeline",
};

/** What each kind may watch: the server's table (`validate_dbt_condition`), anything else is a 422. */
export const SCOPES_ALLOWED: Record<DbtAlertKind, DbtAlertScopeKind[]> = {
  node_failed: ["project", "node", "tag", "pipeline"],
  freshness_error: ["project", "node", "tag"],
  freshness_warn: ["project", "node", "tag"],
  pipeline_failed: ["project", "pipeline"],
  build_time_above: ["project"],
  deadline_missed: ["pipeline"],
};

/** The scopes offered for a kind in the dialog: what the server allows, the model only when the row came from one. */
export function scopeKindsFor(kind: DbtAlertKind, hasNode: boolean): DbtAlertScopeKind[] {
  if (kind === "deadline_missed") return ["pipeline"];
  const order: DbtAlertScopeKind[] = kind === "pipeline_failed" ? ["project", "pipeline"] : hasNode ? ["node", "tag", "project"] : ["tag", "project"];
  return order.filter((k) => SCOPES_ALLOWED[kind].includes(k));
}

/** "Check every": how often the alert looks, as the cron the Alerts engine runs. */
export const CHECK_EVERY: { value: string; label: string; cron: string }[] = [
  { value: "5m", label: "5 minutes", cron: "*/5 * * * *" },
  { value: "15m", label: "15 minutes", cron: "*/15 * * * *" },
  { value: "1h", label: "1 hour", cron: "0 * * * *" },
];

/** "Quiet period": after it fires, stay silent this long (seconds). */
export const QUIET_PERIOD: { value: string; label: string; seconds: number }[] = [
  { value: "1h", label: "1 hour", seconds: 3600 },
  { value: "4h", label: "4 hours", seconds: 14400 },
  { value: "24h", label: "24 hours", seconds: 86400 },
];

export interface DbtAlertDraft {
  kind: DbtAlertKind;
  scopeKind: DbtAlertScopeKind;
  scopeValue: string;
  thresholdPct: string;
  finishBy: string;
  timezone: string;
  checkEvery: string;
  quiet: string;
  emails: string;
  sendResolved: boolean;
}

export const defaultDraft = (kind: DbtAlertKind, node: string | null, emails: string): DbtAlertDraft => ({
  kind,
  scopeKind: node ? "node" : "project",
  scopeValue: node ?? "",
  thresholdPct: "50",
  finishBy: "",
  timezone: localTimezone(),
  checkEvery: "5m",
  quiet: "4h",
  emails,
  sendResolved: true,
});

function finishByProblem(finishBy: string | null | undefined): string | null {
  const t = (finishBy ?? "").trim();
  if (t === "") return "Enter the finish time.";
  if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(t) || t === "00:00") return "Enter a time from 00:01 to 23:59 (HH:MM).";
  return null;
}

function timezoneProblem(timezone: string | null | undefined): string | null {
  const z = (timezone ?? "").trim();
  if (z === "") return "Choose the time zone.";
  try {
    new Intl.DateTimeFormat("en-US", { timeZone: z });
  } catch {
    return "Enter a known time zone.";
  }
  return null;
}

/** The thing a person has to fix before "Create alert" works; `null` when the draft is complete. */
export function draftProblem(d: DbtAlertDraft): string | null {
  if (!SCOPES_ALLOWED[d.kind].includes(d.scopeKind)) return d.kind === "deadline_missed" ? "Choose a pipeline to watch." : `${ALERT_KIND_LABEL[d.kind]} cannot watch ${SCOPE_KIND_LABEL[d.scopeKind].toLowerCase()}; pick another place to watch.`;
  if (d.scopeKind !== "project" && d.scopeValue.trim() === "") return d.scopeKind === "tag" ? "Enter the tag to watch." : d.scopeKind === "pipeline" ? "Enter the pipeline to watch." : "Choose the model to watch.";
  if (d.kind === "deadline_missed") {
    const p = finishByProblem(d.finishBy) ?? timezoneProblem(d.timezone);
    if (p) return p;
  }
  if (d.kind === "build_time_above") {
    const n = Number(d.thresholdPct);
    if (!Number.isInteger(n) || n < 10 || n > 1000) return "The limit is a whole number from 10 to 1000.";
  }
  if (d.emails.split(",").map((a) => a.trim()).filter(Boolean).length === 0) return "Add at least one email address to send to.";
  return null;
}

export function scopeOf(d: Pick<DbtAlertDraft, "scopeKind" | "scopeValue">): DbtAlertScope {
  return d.scopeKind === "project" ? { kind: "project", value: null } : { kind: d.scopeKind, value: d.scopeValue.trim() };
}

/** `name` for the schedule: what it watches, so the Alerts list reads on its own. */
export function alertName(d: DbtAlertDraft, nodeName: string | null): string {
  const what = d.scopeKind === "node" ? (nodeName ?? d.scopeValue) : d.scopeKind === "project" ? "project" : `${d.scopeKind} ${d.scopeValue.trim()}`;
  return `dbt: ${ALERT_KIND_LABEL[d.kind].toLowerCase()} · ${what}`;
}

export function buildDbtAlert(d: DbtAlertDraft, ctx: { projectId: string; environmentId: string; nodeName: string | null; timezone: string }): CreateSchedule {
  const condition: DbtAlertCondition = {
    kind: d.kind,
    project_id: ctx.projectId,
    environment_id: ctx.environmentId,
    scope: scopeOf(d),
    ...(d.kind === "build_time_above" ? { threshold_pct: Number(d.thresholdPct) } : d.kind === "deadline_missed" ? {} : { threshold_pct: null }),
    ...(d.kind === "deadline_missed" ? { deadline: { finish_by: d.finishBy.trim(), timezone: d.timezone } } : {}),
    send_resolved: d.sendResolved,
  };
  return {
    type: "dbt_alert",
    name: alertName(d, ctx.nodeName),
    active: true,
    crontab: CHECK_EVERY.find((c) => c.value === d.checkEvery)?.cron ?? CHECK_EVERY[0].cron,
    timezone: ctx.timezone,
    dbt_condition: condition,
    // Each kind counts open incidents; the alert fires when there is at least one.
    validator_type: "operator",
    validator_config: { op: ">", threshold: 0 },
    grace_period_s: QUIET_PERIOD.find((q) => q.value === d.quiet)?.seconds ?? 14400,
    recipients: [{ kind: "email", config: { addresses: d.emails.split(",").map((a) => a.trim()).filter(Boolean) } }],
  };
}

/** One line for the Alerts list and detail: what a dbt alert watches. */
export function conditionLine(c: DbtAlertCondition): string {
  if (c.kind === "deadline_missed") {
    return c.deadline ? `${c.scope.value ?? ""} must finish by ${c.deadline.finish_by} (${c.deadline.timezone})` : `${ALERT_KIND_LABEL[c.kind]} on ${c.scope.value ?? "a pipeline"}`;
  }
  const base = c.kind === "build_time_above" ? `Build time is above ${c.threshold_pct ?? "?"}% of the 14-day median` : ALERT_KIND_LABEL[c.kind];
  const scope = c.scope.kind === "project" ? "in the whole project" : c.scope.kind === "node" ? `on ${c.scope.value?.split(".").pop() ?? "a model"}` : `on ${c.scope.kind} ${c.scope.value ?? ""}`.trim();
  return `${base} ${scope}`;
}

/** What to fix before a dbt alert can be saved; `null` when the condition is complete. */
export function conditionProblem(c: DbtAlertCondition): string | null {
  if (!SCOPES_ALLOWED[c.kind].includes(c.scope.kind)) return `${ALERT_KIND_LABEL[c.kind]} cannot watch ${SCOPE_KIND_LABEL[c.scope.kind].toLowerCase()}; pick another place to watch.`;
  if (c.scope.kind !== "project" && (c.scope.value ?? "").trim() === "") return c.scope.kind === "tag" ? "Enter the tag to watch." : c.scope.kind === "pipeline" ? "Enter the pipeline to watch." : "Enter the model to watch.";
  if (c.kind === "deadline_missed") {
    if (c.threshold_pct != null) return "The limit is only for build time alerts.";
    if (!c.deadline) return "Enter the finish time and time zone.";
    const p = finishByProblem(c.deadline.finish_by) ?? timezoneProblem(c.deadline.timezone);
    if (p) return p;
  } else if (c.deadline) {
    return "The deadline is only for a deadline missed alert.";
  }
  if (c.kind === "build_time_above") {
    const n = c.threshold_pct;
    if (n == null || !Number.isInteger(n) || n < 10 || n > 1000) return "The limit is a whole number from 10 to 1000.";
  }
  return null;
}

/**
 * A refused save of a dbt alert, in words. `field` says where it belongs: the condition (`dbt_condition_*`)
 * is shown beside the condition, the rest at the top of the form. `null` for an error this does not know,
 * so the caller keeps the server's own message.
 */
export function dbtAlertError(e: unknown): { field: "condition" | "form"; text: string } | null {
  const x = e as { status?: number; code?: string; message?: string } | null;
  if (!x || typeof x !== "object") return null;
  if (x.status === 501 || x.code === "not_implemented") return { field: "form", text: "dbt alerts are not supported on this server yet." };
  if (x.code === "dbt_condition_required") return { field: "condition", text: "Choose what this alert watches before saving." };
  // The server's own sentence names a field of the request body; the person sees the form, not the body.
  if (x.code === "dbt_condition_invalid") return { field: "condition", text: "The server did not accept this condition. Check what it watches, where, and the limit (10 to 1000 percent), then try again." };
  if (x.code === "project_not_found" || (x.status === 404 && /project|environment/i.test(x.message ?? ""))) {
    return { field: "form", text: "This dbt project or environment is not in this workspace any more. Create the alert again from its Catalog or Health page." };
  }
  if (x.status === 403) return { field: "form", text: "You cannot save a dbt alert here. It needs permission to manage alerts and to read this workspace's dbt projects and their runs. Ask a workspace admin." };
  return null;
}

/** The `warnings` of a saved alert: orval hands back `{ data }`, a bare detail in tests. Empty when absent. */
export function savedWarnings(res: unknown): string[] {
  const r = res as { warnings?: unknown; data?: { warnings?: unknown } } | undefined;
  const w = r?.data?.warnings ?? r?.warnings;
  return Array.isArray(w) ? w.filter((x): x is string => typeof x === "string") : [];
}
