import { Link, useParams } from "react-router-dom";
import { ChevronRight } from "lucide-react";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { pipelinesPath } from "@/lib/pipelinesRoutes";

type Step = { key: string; label: string; to?: string; perm?: string; soon?: boolean };

/** The flow in the order the work goes (menu spec §3.5). Design has no page yet, so it is listed as soon. */
const STEPS: Step[] = [
  { key: "design", label: "Design", soon: true },
  { key: "develop", label: "Develop", to: "projects", perm: "dbt:read" },
  { key: "changes", label: "Changes", to: "changes", perm: "dbt:cr:read" },
  { key: "deploy", label: "Deploy", to: "deploy", perm: "dbt:release:read" },
  { key: "operate", label: "Operate", to: "", perm: "dbt:read" },
];

const CHIP = "inline-flex items-center gap-2 rounded-md px-2 py-1 text-sm";

/**
 * The flow shown once at the top of Pipelines Home, not as more menu groups. A step links to its page when the
 * reader holds that page's permission; a step without a page, or without the permission, is plain text.
 */
export function FlowStepper() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  return (
    <nav aria-label="Pipelines flow" data-testid="flow-stepper" className="mb-4">
      <ol className="flex flex-wrap items-center gap-1">
        {STEPS.map((s, i) => {
          const linked = s.to !== undefined && !s.soon && (s.perm === undefined || can(s.perm));
          const number = (
            <span className="flex size-5 items-center justify-center rounded-full border text-xs tabular-nums" aria-hidden="true">
              {i + 1}
            </span>
          );
          return (
            <li key={s.key} className="flex items-center gap-1">
              {i > 0 ? <ChevronRight className="size-4 text-muted-foreground" aria-hidden="true" /> : null}
              {linked ? (
                <Link
                  to={pipelinesPath(ws, s.to)}
                  className={`${CHIP} font-medium hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring`}
                >
                  {number}
                  {s.label}
                </Link>
              ) : (
                <span className={`${CHIP} text-muted-foreground`} aria-disabled="true">
                  {number}
                  {s.label}
                  {s.soon ? <span className="text-xs">(soon)</span> : null}
                </span>
              )}
            </li>
          );
        })}
      </ol>
    </nav>
  );
}
