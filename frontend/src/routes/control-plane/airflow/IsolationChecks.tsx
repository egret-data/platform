import { Check, CircleDashed, ShieldCheck, X } from "lucide-react";

import type { AirflowCheck, AirflowCheckState } from "@/api/generated/model";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { Button } from "@/components/ui/button";
import { CHECK_TEXT } from "./airflowTexts";

// `not checked` has its own shape and word: it must never read as passed.
const STATE: Record<AirflowCheckState, { word: string; Icon: typeof Check; icon: string; color: string }> = {
  passed: { word: "passed", Icon: Check, icon: "check", color: "text-success" },
  failed: { word: "failed", Icon: X, icon: "cross", color: "text-destructive" },
  not_checked: { word: "not checked", Icon: CircleDashed, icon: "dashed", color: "text-muted-foreground" },
};

export function IsolationChecks({ checks, onCheck, checking }: { checks: AirflowCheck[]; onCheck?: () => void; checking: boolean }) {
  return (
    <section className="rounded-lg border p-4">
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
        <h2 className="flex items-center gap-2 text-base font-semibold">
          <ShieldCheck aria-hidden="true" className="size-4" />
          Isolation checks
        </h2>
        {onCheck ? (
          <Button variant="outline" size="sm" disabled={checking} onClick={onCheck}>
            Check now
          </Button>
        ) : null}
      </div>
      <ul aria-label="Isolation checks" className="divide-y">
        {checks.map((c) => {
          const s = STATE[c.state] ?? STATE.not_checked;
          return (
            <li key={c.check} className="flex gap-3 py-2 text-sm">
              <s.Icon aria-hidden="true" data-check-icon={s.icon} className={`mt-0.5 size-4 shrink-0 ${s.color}`} />
              <div className="min-w-0">
                <div>
                  {CHECK_TEXT[c.check]?.name ?? c.check}{" "}
                  <span className="text-muted-foreground">
                    · {s.word}
                    {c.state !== "not_checked" && c.checked_at ? (
                      <>
                        {" "}
                        <RelativeTime iso={c.checked_at} />
                      </>
                    ) : null}
                  </span>
                </div>
                <div className="text-xs text-muted-foreground">{CHECK_TEXT[c.check]?.what}</div>
              </div>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
