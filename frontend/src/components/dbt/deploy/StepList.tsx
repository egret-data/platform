import { CheckCircle2, Circle, CircleHelp, Loader2, MinusCircle, XCircle, type LucideIcon } from "lucide-react";
import { cn } from "@/lib/utils";

export type StepItem = { key: string; title: string; detail?: string; state: "pending" | "running" | "done" | "failed" | "skipped"; time?: string };

const STATE: Record<StepItem["state"], { word: string; icon: LucideIcon; className: string }> = {
  pending: { word: "Not started", icon: Circle, className: "text-muted-foreground" },
  running: { word: "In progress", icon: Loader2, className: "animate-spin text-primary motion-reduce:animate-none" },
  done: { word: "Done", icon: CheckCircle2, className: "text-success" },
  failed: { word: "Failed", icon: XCircle, className: "text-destructive" },
  skipped: { word: "Skipped", icon: MinusCircle, className: "text-muted-foreground" },
};

const UNKNOWN = { word: "Unknown step", icon: CircleHelp, className: "text-muted-foreground" };

/** Steps in order, each with its state as an icon and a word (the word is read, the icon is seen). */
export function StepList({ items, label }: { items: StepItem[]; label: string }) {
  return (
    <ol aria-label={label} className="space-y-3">
      {items.map((item) => {
        const known = Object.hasOwn(STATE, item.state);
        const { word, icon: Icon, className } = known ? STATE[item.state] : UNKNOWN;
        return (
          <li key={item.key} data-state={item.state} className="flex gap-3 text-sm">
            <Icon aria-hidden="true" className={cn("mt-0.5 h-4 w-4 shrink-0", className)} />
            <div className="min-w-0 flex-1">
              <p className={cn("break-words", item.state === "running" && "font-semibold", (item.state === "pending" || item.state === "skipped") && "text-muted-foreground")}>
                <span className={known ? "sr-only" : "mr-1 font-medium"}>{word}: </span>
                {item.title}
              </p>
              {item.detail ? <p className="break-words text-muted-foreground">{item.detail}</p> : null}
            </div>
            {item.time ? <span className="shrink-0 tabular-nums text-muted-foreground">{item.time}</span> : null}
          </li>
        );
      })}
    </ol>
  );
}
