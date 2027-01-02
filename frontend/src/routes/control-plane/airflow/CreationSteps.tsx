import { Check, Circle, Loader2, X } from "lucide-react";

import { RelativeTime } from "@/components/explore/RelativeTime";
import { CREATING_PHASES, STEP_TEXT, type CreatingPhase } from "./airflowTexts";

export function CreationSteps({ step, blocked, since }: { step: CreatingPhase; blocked: boolean; since: string }) {
  const at = CREATING_PHASES.indexOf(step);
  return (
    <section className="mb-4 rounded-lg border p-4">
      <h2 className="mb-3 text-base font-semibold">Creation</h2>
      <ol aria-label="Creation steps" className="space-y-2">
        {CREATING_PHASES.map((phase, n) => {
          const done = n < at;
          const now = n === at;
          return (
            <li key={phase} aria-current={now ? "step" : undefined} className={`flex gap-3 text-sm ${done || now ? "" : "text-muted-foreground"}`}>
              {done ? (
                <Check aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-success" />
              ) : now && blocked ? (
                <X aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-destructive" />
              ) : now ? (
                <Loader2 aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-primary motion-safe:animate-spin" />
              ) : (
                <Circle aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
              )}
              <div>
                {STEP_TEXT[phase]}
                {now ? (
                  <span className="block text-xs text-muted-foreground">
                    {blocked ? "Failed" : "In progress"}, since <RelativeTime iso={since} />
                  </span>
                ) : (
                  <span className="sr-only">{done ? ", done" : ", not started"}</span>
                )}
              </div>
            </li>
          );
        })}
      </ol>
    </section>
  );
}
