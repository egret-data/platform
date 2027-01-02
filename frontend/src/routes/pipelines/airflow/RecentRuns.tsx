import { useState, type KeyboardEvent } from "react";
import { Link } from "react-router-dom";
import { cn } from "@/lib/utils";
import { runPath } from "./airflowPaths";
import type { AirflowRecentRun } from "./airflowRunTypes";
import { runState } from "./runStates";
import { dayTime, duration } from "./runTexts";

const MAX_PX = 24;
const MIN_PX = 4;

const FILL: Record<string, string> = {
  success: "bg-success", destructive: "bg-destructive", primary: "bg-primary", highlight: "bg-highlight",
};

/**
 * The last runs of one pipeline as bars: height by duration against the longest of the row, colour by state, and
 * the state in words in each link's name. One tab stop; the arrows walk the bars.
 */
export function RecentRuns({ ws, dag, runs }: { ws: string; dag: string; runs: AirflowRecentRun[] }) {
  const bars = runs.filter((r) => !r.is_try).slice(-14);
  const [chosen, setChosen] = useState<string | null>(null);
  if (bars.length === 0) return null;
  const current = bars.some((r) => r.id === chosen) ? chosen : bars[bars.length - 1].id;
  const longest = Math.max(...bars.map((r) => r.duration_s ?? 0));

  const onKeyDown = (e: KeyboardEvent<HTMLAnchorElement>) => {
    const links = Array.from(e.currentTarget.closest("ul")!.querySelectorAll("a"));
    const here = links.indexOf(e.currentTarget);
    const to = new Map([
      ["ArrowLeft", here - 1], ["ArrowRight", here + 1], ["Home", 0], ["End", links.length - 1],
    ]).get(e.key);
    if (to === undefined) return;
    e.preventDefault();
    const next = Math.min(Math.max(to, 0), links.length - 1);
    setChosen(bars[next].id);
    links[next].focus();
  };

  return (
    <ul aria-label={`Recent runs of ${dag}`} className="flex h-6 items-end">
      {bars.map((r) => {
        const shown = runState({ state: r.state, interrupted: r.interrupted, stopping: false });
        const name = [`${dayTime(r.run_after)}: ${shown.label.toLowerCase()}`, r.duration_s === null ? null : duration(r.duration_s)]
          .filter(Boolean)
          .join(", ");
        const height = longest > 0 ? Math.max(MIN_PX, Math.round(((r.duration_s ?? 0) / longest) * MAX_PX)) : MIN_PX;
        return (
          <li key={r.id} className="flex">
            <Link
              to={runPath(ws, r.id)}
              aria-label={name}
              title={name}
              tabIndex={r.id === current ? 0 : -1}
              onFocus={() => setChosen(r.id)}
              onKeyDown={onKeyDown}
              className="flex h-6 w-2 items-end rounded-sm px-px focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <span className={cn("w-full rounded-sm", FILL[shown.tone] ?? "bg-muted-foreground/50")} style={{ height: `${height}px` }} />
            </Link>
          </li>
        );
      })}
    </ul>
  );
}
