import { AlertTriangle, CheckCircle2, Circle, Loader2 } from "lucide-react";
import type { DbtDeploymentDetailDto } from "@/api/generated/model";
import { cn } from "@/lib/utils";

export const WAP_PHASES = ["granting", "writing", "auditing", "publishing", "gc"] as const;
type Phase = (typeof WAP_PHASES)[number];
export type PhaseState = "done" | "active" | "failed" | "pending";

const LABEL: Record<Phase, string> = { granting: "Granting", writing: "Writing", auditing: "Auditing", publishing: "Publishing", gc: "Cleanup" };

/** The timeline event kinds that belong to each phase, so a failure can show the server's one line. */
const KINDS: Record<Phase, string[]> = {
  granting: ["grants_requested", "grants_effective"],
  writing: ["write_started", "copy_failed"],
  auditing: ["audit_passed", "audit_failed"],
  publishing: ["publish_started", "publish_finished", "schema_failed", "publish_failed"],
  gc: ["gc_done", "gc_failed"],
};

/** What a red step means for the reader, in plain words. */
export const FAILED_TEXT: Record<Phase, string> = {
  granting: "Grants failed: the engine did not load the access rules for the build, so nothing was built. Readers still see the previous release.",
  writing: "Build failed: a model could not be built into the release schema. Readers still see the previous release.",
  auditing: "Audit failed: tests did not pass, readers still see the previous release.",
  publishing: "Publish failed: switching the views stopped part-way, so a few views may already show the new release. Deploy again, or roll back.",
  gc: "Cleanup failed: the new release is live. Old release schemas are collected on the next run.",
};

/** A publish that stopped before the first view moved (`schema_failed`, with no failed revert). */
const NOTHING_SWITCHED = "Publish failed: no view was switched. Readers still see the previous release.";

/** Only a write-audit-publish deployment has steps; others carry none of these fields. */
export function hasPhases(d: DbtDeploymentDetailDto): boolean {
  return Boolean(d.phase || d.failed_phase || d.wap || (d.timeline.phases ?? []).length > 0);
}

export function phaseStates(d: DbtDeploymentDetailDto): PhaseState[] {
  const failed = d.failed_phase ?? null;
  if (failed) {
    const at = WAP_PHASES.indexOf(failed);
    return WAP_PHASES.map((_, i) => (i < at ? "done" : i === at ? "failed" : "pending"));
  }
  if (d.status === "active" || d.status === "superseded") return WAP_PHASES.map(() => "done");
  const cur = d.phase ? WAP_PHASES.indexOf(d.phase) : -1;
  return WAP_PHASES.map((_, i) => (i < cur ? "done" : i === cur ? "active" : "pending"));
}

function detailFor(d: DbtDeploymentDetailDto, phase: Phase): string | null {
  const ev = [...(d.timeline.phases ?? [])].reverse().find((e) => KINDS[phase].includes(e.kind) && e.detail);
  return ev?.detail ?? null;
}

/** granting → writing → auditing → publishing → gc, as a compact row; a failed step is red and explained below. */
export default function PhaseStepper({ dep }: { dep: DbtDeploymentDetailDto }) {
  if (!hasPhases(dep)) return null;
  const states = phaseStates(dep);
  const failed = dep.failed_phase ?? null;
  const detail = failed ? detailFor(dep, failed) : null;
  const phases = dep.timeline.phases ?? [];
  const nothingSwitched = phases.some((e) => e.kind === "schema_failed") && !phases.some((e) => e.kind === "revert_failed");
  return (
    <section aria-labelledby="dep-phases" className="space-y-3" data-testid="phase-stepper">
      <h2 id="dep-phases" className="text-base font-semibold">
        Safe publish steps
      </h2>
      <ol className="flex flex-wrap items-center gap-x-2 gap-y-2 text-sm">
        {WAP_PHASES.map((p, i) => {
          const st = states[i];
          const Icon = st === "done" ? CheckCircle2 : st === "failed" ? AlertTriangle : st === "active" ? Loader2 : Circle;
          return (
            <li key={p} data-testid={`phase-${p}`} data-state={st} aria-current={st === "active" ? "step" : undefined} className="flex items-center gap-2">
              <span
                className={cn(
                  "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1",
                  st === "done" && "border-transparent bg-secondary text-foreground",
                  st === "active" && "border-primary text-foreground",
                  st === "failed" && "border-destructive bg-destructive/10 text-destructive",
                  st === "pending" && "text-muted-foreground",
                )}
              >
                <Icon aria-hidden="true" className={cn("h-3.5 w-3.5", st === "active" && "animate-spin")} />
                {LABEL[p]}
                <span className="sr-only">{st === "done" ? ", done" : st === "failed" ? ", failed" : st === "active" ? ", in progress" : ", not started"}</span>
              </span>
              {i < WAP_PHASES.length - 1 ? <span aria-hidden="true" className="text-muted-foreground">→</span> : null}
            </li>
          );
        })}
      </ol>
      {failed ? (
        <div role="alert" data-testid="phase-failed" className="text-sm text-destructive">
          <p>{nothingSwitched ? NOTHING_SWITCHED : FAILED_TEXT[failed]}</p>
          {detail ? <p className="mt-1 break-words text-muted-foreground">{detail}</p> : null}
        </div>
      ) : null}
    </section>
  );
}
