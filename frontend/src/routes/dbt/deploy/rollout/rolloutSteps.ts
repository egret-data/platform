import { AlertTriangle, Ban, CheckCircle2, Circle, Clock, Layers, Play, XCircle, type LucideIcon } from "lucide-react";
import type { StepItem } from "@/components/dbt/deploy/StepList";
import { activatesText, approvalsMissing, personName, shortUser } from "@/routes/dbt/deploy/deployStatus";
import { CODE_TEXT, T } from "./rolloutTexts";
import type { DbtDeploymentDetailDto, DbtRolloutStep } from "./rolloutTypes";

export type TimelineStep = { icon: LucideIcon; title: string; detail?: string; at?: string };

/** The deployment's story without Airflow, oldest first: requested, each decision, started, then how it ended. */
export function timelineSteps(d: DbtDeploymentDetailDto): TimelineStep[] {
  const t = d.timeline;
  const requester = d.requested_by ? personName(d.requested_by) : t.requested_by ? shortUser(t.requested_by) : null;
  const steps: TimelineStep[] = [{ icon: Clock, title: requester ? `Requested by ${requester}` : "Requested", detail: d.note ?? undefined, at: t.requested_at }];
  // A rejection also arrives as its own event with the actor and reason; show it once.
  for (const a of t.approvals) {
    if (a.decision === "reject" && t.rejected) continue;
    steps.push({
      icon: a.decision === "approve" ? CheckCircle2 : XCircle,
      title: `${a.decision === "approve" ? "Approved" : "Rejected"} by ${personName({ display_name: a.display_name }, a.user)}`,
      detail: a.reason ?? undefined,
      at: a.at,
    });
  }
  if (d.status === "pending_approval") steps.push({ icon: Circle, title: T.waitingApproval(approvalsMissing(d.required_approvals, t.approvals)) });
  if (d.status === "approved" && d.activates_at) steps.push({ icon: Clock, title: activatesText(d.activates_at) });
  if (t.started_at) steps.push({ icon: Play, title: "Deploy started", at: t.started_at });
  if (t.rejected) {
    steps.push({ icon: XCircle, title: t.rejected.actor ? T.rejectedBy(personName(t.rejected.actor)) : "Rejected", detail: t.rejected.reason ?? undefined, at: t.rejected.at });
  }
  if (t.cancelled) {
    steps.push({ icon: Ban, title: t.cancelled.actor ? `Cancelled by ${personName(t.cancelled.actor)}` : "Cancelled", detail: t.cancelled.reason ?? undefined, at: t.cancelled.at });
  }
  if (t.superseded_at) steps.push({ icon: Layers, title: "Superseded by a newer deployment", at: t.superseded_at });
  // `finished_at` tells the same story for these three, so only a deployment without the event falls back to it.
  const told = (d.status === "cancelled" && t.cancelled) || (d.status === "rejected" && t.rejected) || (d.status === "superseded" && t.superseded_at);
  if (t.finished_at && !told) {
    steps.push({
      icon: d.status === "failed" ? AlertTriangle : CheckCircle2,
      title: d.status === "failed" ? "Deploy failed" : d.status === "cancelled" ? "Cancelled" : d.status === "rejected" ? "Rejected" : d.status === "superseded" ? "Superseded" : "Finished",
      detail: failureBanner(d) ? undefined : (t.error ?? undefined),
      at: t.finished_at,
    });
  }
  return steps;
}

/** The red banner says why a deployment failed; the timeline then leaves the message out so it shows once. A bare phase code is left to the step row. */
export function failureBanner(d: DbtDeploymentDetailDto): boolean {
  const e = d.timeline.error;
  return d.status === "failed" && !!e && !(d.failed_phase && /^[a-z_]+$/.test(e));
}

type Options = { airflow: boolean; release: string; before: string | null; now: number };

const DEFAULT_LIMIT = 60;
export const confirmLimit = (d: DbtDeploymentDetailDto) => d.confirm_seconds ?? DEFAULT_LIMIT;

const STEP_STATES: readonly string[] = ["running", "done", "failed"];

/** Whole seconds between two instants, never below zero; null when either is not a time. */
function between(from: string, to: number): number | null {
  const s = Math.floor((to - Date.parse(from)) / 1000);
  return Number.isFinite(s) ? Math.max(0, s) : null;
}

function approvalLine(d: DbtDeploymentDetailDto): StepItem {
  const key = "approval";
  const approvals = d.timeline.approvals;
  const rejected = approvals.find((a) => a.decision === "reject");
  if (d.status === "rejected") {
    const who = d.timeline.rejected?.actor ? personName(d.timeline.rejected.actor) : rejected ? personName({ display_name: rejected.display_name }, rejected.user) : "someone";
    return { key, title: T.rejectedBy(who), state: "failed" };
  }
  if (d.status === "pending_approval") return { key, title: T.waitingApproval(approvalsMissing(d.required_approvals, approvals)), state: "running" };
  const names = approvals.filter((a) => a.decision === "approve").map((a) => personName({ display_name: a.display_name }, a.user));
  return { key, title: names.length ? T.approvedBy(names.join(" and ")) : T.noApproval, state: "done" };
}

function stepLine(s: DbtRolloutStep, d: DbtDeploymentDetailDto, o: Options, index: number): StepItem {
  const key = `${s.step}-${index}`;
  const known = STEP_STATES.includes(s.state);
  const state = s.state as StepItem["state"];
  const running = s.state === "running";
  const elapsed = between(s.started_at, s.finished_at ? Date.parse(s.finished_at) : o.now);
  const titles: Record<string, string> = {
    checking: T.checking,
    pointing: T.pointing(o.release),
    confirming: running
      ? T.confirmingRunning
      : s.done != null && s.total != null
        ? T.confirmed(s.done, s.total)
        : T.notConfirmed(o.release),
    returning: T.putBack(o.before),
  };
  const title = known && Object.hasOwn(titles, s.step) ? titles[s.step]! : T.unknown;

  const detail: string[] = [];
  if (s.state === "failed" && s.code) detail.push(CODE_TEXT[s.code] ?? T.unknown);
  if (s.step === "confirming" && running && s.done != null && s.total != null) {
    detail.push(T.loadedSoFar(s.done, s.total));
    const names = s.waiting_for ?? [];
    if (names.length) detail.push(T.stillWaiting(names, s.total - s.done - names.length));
  }

  let time: string | undefined;
  if (elapsed != null) {
    const limit = confirmLimit(d);
    time = s.step === "confirming" && running ? T.ofSeconds(Math.min(elapsed, limit), limit) : T.seconds(elapsed);
  }
  return { key, title, state, detail: detail.length ? detail.join(" ") : undefined, time };
}

/** The lines of one deployment's card. Without Airflow they are today's timeline. */
export function deploymentLines(d: DbtDeploymentDetailDto, o: Options): StepItem[] {
  if (!o.airflow) {
    return timelineSteps(d).map((s, i) => ({ key: `t-${i}`, title: s.title, detail: s.detail, state: d.status === "pending_approval" && !s.at ? "running" : "done" }));
  }
  const steps = (d.steps ?? []).filter((s) => s.step !== "starting").map((s, i) => stepLine(s, d, o, i));
  return [approvalLine(d), ...steps];
}

const RANK: Record<string, number> = { running: 1, done: 2, failed: 2 };

/**
 * An answer that arrives late must not turn a step back: a step keeps the furthest state it was seen in,
 * and a step once seen stays.
 */
export function forwardOnly(seen: DbtRolloutStep[], next: DbtRolloutStep[]): DbtRolloutStep[] {
  const id = (s: DbtRolloutStep) => `${s.step}@${s.started_at}`;
  const before = new Map(seen.map((s) => [id(s), s]));
  const out = next.map((s) => {
    const old = before.get(id(s));
    before.delete(id(s));
    if (!old) return s;
    const oldRank = RANK[old.state] ?? 0;
    const rank = RANK[s.state] ?? 0;
    if (oldRank > rank) return old;
    return oldRank === rank && (old.done ?? 0) > (s.done ?? 0) ? old : s;
  });
  return [...out, ...before.values()].sort((a, b) => Date.parse(a.started_at) - Date.parse(b.started_at));
}
