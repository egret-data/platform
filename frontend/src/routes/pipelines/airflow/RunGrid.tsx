import { Fragment, useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { Link, useNavigate } from "react-router-dom";
import { ArrowUp, Check, ChevronDown, ChevronRight, X, type LucideIcon } from "lucide-react";
import { isFinalReadError } from "@/components/dbt/dbtErrors";
import { Button } from "@/components/ui/button";
import { ScrollX } from "@/components/ui/scroll-cue";
import type { StatusTone } from "@/components/ui/status-badge";
import { cn } from "@/lib/utils";
import { taskPath } from "./airflowPaths";
import type { AirflowGridRun, AirflowGridTask, AirflowTaskState } from "./airflowRunTypes";
import { axisLabel, buildRows, columnLabels, legendStates, ROW_PX, windowOf, type GridRow } from "./gridModel";
import { runState, taskState } from "./runStates";
import { dayTime, duration } from "./runTexts";
import { useTaskCopies } from "./runsApi";

const SOLID: Record<StatusTone, string> = {
  success: "bg-success text-background",
  destructive: "bg-destructive text-background",
  highlight: "bg-highlight text-background",
  primary: "bg-primary text-primary-foreground",
  neutral: "bg-muted text-foreground",
  inactive: "bg-muted-foreground/40 text-foreground",
};

/** The glyphs of the approved grid; every other state keeps the icon of its badge. */
const GLYPH: Partial<Record<AirflowTaskState, LucideIcon>> = { success: Check, failed: X, upstream_failed: ArrowUp };

function Square({ state }: { state: AirflowTaskState | null }) {
  if (state === null) return <span className="h-1 w-1 rounded-full bg-border" aria-hidden="true" />;
  const shown = taskState(state);
  const Icon = GLYPH[state] ?? shown.icon;
  return (
    <span className={cn("flex h-5 w-5 items-center justify-center rounded", SOLID[shown.tone])} aria-hidden="true">
      <Icon className="h-3 w-3" />
    </span>
  );
}

const FOCUS = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
/** The first column stays while the runs scroll under it. */
const FIRST = "sticky left-0 z-10 w-36 max-w-36 bg-background pr-2 text-left font-normal sm:w-56 sm:max-w-56";

function Copies({ ws, runId, taskId }: { ws: string; runId: string; taskId: string }) {
  const read = useTaskCopies(ws, runId, taskId);
  const failed = read.isError ? <p className="w-full text-destructive">The copies could not be read.</p> : null;
  // A later read that fails keeps the copies; only 403 and 404 take them away.
  if (!read.data || isFinalReadError(read.error)) {
    return failed ?? <p className="text-muted-foreground">Reading the copies…</p>;
  }
  return (
    <div className="flex flex-wrap items-center gap-2">
      {failed}
      {read.data.pages.flatMap((p) => p.tasks).map((t) => {
        const shown = taskState(t.state);
        return (
          <Link
            key={t.map_index}
            to={taskPath(ws, runId, taskId, { index: t.map_index, tab: "log" })}
            className="rounded border px-2 py-0.5 hover:bg-muted"
          >
            {`Copy ${t.map_index}: ${shown.label}`}
          </Link>
        );
      })}
      {read.hasNextPage ? (
        <Button variant="outline" size="sm" onClick={() => void read.fetchNextPage()}>Show more copies</Button>
      ) : null}
    </div>
  );
}

/** Where the focus is: row -1 is the row of run bars, column -1 the task names. */
type At = { r: number; c: number };

export function RunGrid({
  ws, dag, tasks, runs, chosenId, onChoose,
}: {
  ws: string;
  dag: string;
  tasks: AirflowGridTask[];
  runs: AirflowGridRun[];
  chosenId: string | null;
  onChoose: (runId: string) => void;
}) {
  const navigate = useNavigate();
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [copiesOf, setCopiesOf] = useState<string | null>(null);
  const [at, setAt] = useState<At | null>(null);
  const [view, setView] = useState({ top: 0, height: 800 });
  const table = useRef<HTMLTableElement>(null);
  const body = useRef<HTMLTableSectionElement>(null);
  const moveFocus = useRef(false);

  const chosen = runs.findIndex((r) => r.run.id === chosenId);
  const rows = buildRows(tasks, runs, open, chosen < 0 ? runs.length - 1 : chosen);
  const labels = columnLabels(runs);
  const longest = Math.max(0, ...runs.map((r) => r.run.duration_s ?? 0));

  const hasName = (row: GridRow | undefined) => row?.kind === "group" || (row?.kind === "task" && row.hasCopies);
  // Kept inside the grid as it is now: a run or a task may be gone since the focus was put there.
  const clamp = ({ r, c }: At): At => {
    let row = Math.min(Math.max(r, -1), rows.length - 1);
    if (rows[row]?.kind === "divider") row += r > (at?.r ?? 0) ? 1 : -1;
    const first = hasName(rows[row]) ? -1 : 0;
    return { r: row, c: Math.min(Math.max(c, first), runs.length - 1) };
  };
  const here = clamp(at ?? { r: 0, c: chosen < 0 ? runs.length - 1 : chosen });

  const measure = useCallback(() => {
    const top = body.current?.getBoundingClientRect().top ?? 0;
    setView((v) => (v.top === top && v.height === window.innerHeight ? v : { top, height: window.innerHeight }));
  }, []);
  useLayoutEffect(measure);
  useEffect(() => {
    // Captured: the page may scroll in the shell's own container, whose events do not bubble.
    window.addEventListener("scroll", measure, true);
    window.addEventListener("resize", measure);
    return () => {
      window.removeEventListener("scroll", measure, true);
      window.removeEventListener("resize", measure);
    };
  }, [measure]);

  // The newest runs are at the right: a narrow window opens on them.
  useLayoutEffect(() => {
    const scroller = table.current?.closest("[data-scroll-x]");
    if (scroller) scroller.scrollLeft = scroller.scrollWidth;
  }, []);

  useEffect(() => {
    if (!moveFocus.current) return;
    moveFocus.current = false;
    table.current?.querySelector<HTMLElement>(`[data-at="${here.r}:${here.c}"]`)?.focus();
  });

  const stop = (r: number, c: number) => ({
    "data-at": `${r}:${c}`,
    tabIndex: here.r === r && here.c === c ? 0 : -1,
    onFocus: () => setAt({ r, c }),
  });

  const onKeyDown = (e: KeyboardEvent<HTMLElement>, r: number, c: number) => {
    if (e.key === " " && c >= 0) {
      e.preventDefault();
      onChoose(runs[c].run.id);
      return;
    }
    const to = new Map<string, At>([
      ["ArrowLeft", { r, c: c - 1 }], ["ArrowRight", { r, c: c + 1 }],
      ["ArrowUp", { r: r - 1, c }], ["ArrowDown", { r: r + 1, c }],
      ["Home", { r, c: 0 }], ["End", { r, c: runs.length - 1 }],
    ]).get(e.key);
    if (!to) return;
    e.preventDefault();
    const next = clamp(to);
    moveFocus.current = true;
    setAt(next);
  };

  const openCell = (row: GridRow, c: number) => {
    const runId = runs[c].run.id;
    if (row.kind === "group") setOpen((o) => ({ ...o, [row.id]: !row.open }));
    else if (row.kind === "task" && row.cells[c] !== null) {
      if (row.hasCopies) {
        onChoose(runId);
        setCopiesOf(row.taskId);
      } else navigate(taskPath(ws, runId, row.taskId, { tab: "log" }));
    } else onChoose(runId);
  };

  const indices = windowOf(rows.length, view.top, view.height, here.r);
  const columns = runs.length + 1;
  const spacer = (count: number) =>
    count > 0 ? (
      <tr aria-hidden="true" style={{ height: count * ROW_PX }}>
        <td colSpan={columns} />
      </tr>
    ) : null;

  const nameCell = (row: Exclude<GridRow, { kind: "divider" }>, r: number) => {
    const pad = { paddingLeft: `${row.depth * 1}rem` };
    if (row.kind === "group") {
      const Chevron = row.open ? ChevronDown : ChevronRight;
      return (
        <button
          type="button"
          {...stop(r, -1)}
          aria-expanded={row.open}
          onKeyDown={(e) => onKeyDown(e, r, -1)}
          onClick={() => setOpen((o) => ({ ...o, [row.id]: !row.open }))}
          className={cn("flex w-full items-center gap-1 rounded-sm font-medium", FOCUS)}
          style={pad}
        >
          <Chevron className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span className="truncate">{row.label}</span>
        </button>
      );
    }
    if (row.hasCopies) {
      return (
        <button
          type="button"
          {...stop(r, -1)}
          aria-expanded={copiesOf === row.taskId}
          onKeyDown={(e) => onKeyDown(e, r, -1)}
          onClick={() => setCopiesOf((t) => (t === row.taskId ? null : row.taskId))}
          className={cn("block w-full truncate rounded-sm text-left underline-offset-2 hover:underline", FOCUS)}
          style={pad}
          title={row.label}
        >
          {row.copies === null ? row.label : `${row.label} ×${row.copies}`}
        </button>
      );
    }
    return <span className="block truncate" style={pad} title={row.label}>{row.label}</span>;
  };

  return (
    <div className="space-y-3">
      <ScrollX>
        {/* A real table (FE-PAGE-4): tasks by runs is tabular, with headers both ways, and ui/table has no fixed
            first column. One tab stop; the arrows walk it. */}
        <table ref={table} role="grid" aria-label={`Runs of ${dag}`} aria-rowcount={rows.length + 2} className="border-collapse text-sm">
          <thead>
            <tr>
              <th scope="col" className={cn(FIRST, "align-bottom")}>
                <span className="sr-only">Task</span>
                {longest > 0 ? (
                  <span aria-hidden="true" className="flex h-16 flex-col items-end justify-between text-xs tabular-nums text-muted-foreground">
                    <span>{axisLabel(longest)}</span>
                    <span>{axisLabel(longest / 2)}</span>
                    <span>0</span>
                  </span>
                ) : null}
              </th>
              {runs.map((r, c) => {
                const shown = runState(r.run);
                const name = [
                  `Choose the run of ${dayTime(r.run.run_after)}: ${shown.label.toLowerCase()}`,
                  r.run.duration_s === null ? null : duration(r.run.duration_s),
                ].filter(Boolean).join(", ");
                const height = longest > 0 ? Math.max(4, Math.round(((r.run.duration_s ?? 0) / longest) * 64)) : 4;
                return (
                  <th key={r.run.id} scope="col" className={cn("p-0 align-bottom", c === chosen && "bg-muted")}>
                    <button
                      type="button"
                      {...stop(-1, c)}
                      aria-label={name}
                      aria-pressed={c === chosen}
                      title={name}
                      onKeyDown={(e) => onKeyDown(e, -1, c)}
                      onClick={() => onChoose(r.run.id)}
                      className={cn("flex h-16 w-7 items-end justify-center rounded-sm", FOCUS)}
                    >
                      <span className={cn("w-4 rounded-t-sm", SOLID[shown.tone])} style={{ height }} />
                    </button>
                  </th>
                );
              })}
            </tr>
            <tr>
              <td className={FIRST} />
              {runs.map((r, c) => (
                <td key={r.run.id} className={cn("p-0 pb-1 text-center align-top text-xs tabular-nums text-muted-foreground", c === chosen && "bg-muted")}>
                  {labels[c].day}
                  {labels[c].time ? <span className="block">{labels[c].time}</span> : null}
                  {r.run.is_try ? <span className="block font-medium">Try</span> : null}
                </td>
              ))}
            </tr>
          </thead>
          <tbody ref={body}>
            {indices.map((r, i) => {
              const row = rows[r];
              const gap = spacer(r - (i === 0 ? 0 : indices[i - 1] + 1));
              if (row.kind === "divider") {
                return (
                  <Fragment key="divider">
                    {gap}
                    <tr style={{ height: ROW_PX }}>
                      <th colSpan={columns} scope="colgroup" className="text-left text-xs font-medium text-muted-foreground">
                        Not in the graph of this release
                      </th>
                    </tr>
                  </Fragment>
                );
              }
              return (
                <Fragment key={row.id}>
                  {gap}
                  <tr aria-rowindex={r + 3} style={{ height: ROW_PX }}>
                    <th scope="row" className={FIRST}>{nameCell(row, r)}</th>
                    {row.cells.map((state, c) => {
                      const name = `${row.label}, ${dayTime(runs[c].run.run_after)}: ${
                        state === null ? "not in this run" : taskState(state).label.toLowerCase()
                      }`;
                      return (
                        <td key={runs[c].run.id} className={cn("p-0", c === chosen && "bg-muted")}>
                          <button
                            type="button"
                            {...stop(r, c)}
                            aria-label={name}
                            title={name}
                            onKeyDown={(e) => onKeyDown(e, r, c)}
                            onKeyUp={(e) => e.key === " " && e.preventDefault()}
                            onClick={() => openCell(row, c)}
                            className={cn("flex h-7 w-7 items-center justify-center rounded-sm", FOCUS)}
                          >
                            <Square state={state} />
                          </button>
                        </td>
                      );
                    })}
                  </tr>
                  {row.kind === "task" && copiesOf === row.taskId && runs[chosen < 0 ? runs.length - 1 : chosen] ? (
                    <tr>
                      <td colSpan={columns} className="py-1 text-xs">
                        <Copies ws={ws} runId={runs[chosen < 0 ? runs.length - 1 : chosen].run.id} taskId={row.taskId} />
                      </td>
                    </tr>
                  ) : null}
                </Fragment>
              );
            })}
            {spacer(rows.length - 1 - (indices[indices.length - 1] ?? rows.length - 1))}
          </tbody>
        </table>
      </ScrollX>
      <ul aria-label="Legend" className="flex flex-wrap gap-x-4 gap-y-1 text-xs">
        {legendStates(rows).map((s) => (
          <li key={s} className="flex items-center gap-1.5">
            <Square state={s} />
            {taskState(s).label}
          </li>
        ))}
      </ul>
    </div>
  );
}
